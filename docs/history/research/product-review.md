# Vane 独立产品评审与交叉复核

评估于 2026-12-18，基于 Vane `0.5.0-beta.4` 源码 `ff7be44`（工作区只读核查；Rust 生产源码约 9.7 万行、前端 TS/TSX 约 1.73 万行）。本文记录产品评审结论与优先级建议，未纳入开发排期；当前交付与验收以[项目状态](../../status.md)为准，设计约束见[原型重设计](../../roadmap.md#已确认的需求)。

评审严格执行「双阶段盲审隔离」：第一阶段仅基于 [AGENTS.md](../../../AGENTS.md)、项目专题文档、实际源码及 5 个代表性竞品的联网公开资料独立形成并锁定结论；第二阶段再通读[同类产品功能对比与演进建议](../../roadmap.md#产品评审结论)执行批判性交叉评审。

表达约定：文中明确区分 **`[事实]`**（源码或一手文档可核对的客观事实）、**`[推断]`**（基于工程实现与真实 NAS 生态规律的合理推演）与 **`[建议]`**（产品/架构决策观点）。

---

## 核心判断

1. **`[事实 + 推断]` Vane 当前是一个「安全与工程纪律极度硬核、但日常使用闭环严重失衡」的原型系统。** 在 9.7 万行 Rust 源码中，大量研发投入被消耗在了金融级灾难恢复（如凭据轮换恢复日志与复制处置协议、格式 3 成套备份恢复准入）和极保守的防御性门控上；但在资深 NAS 用户最在意的「装得上、接得进、管得全、删得掉、播得稳」五个基础环节上，存在多处直接劝退用户的断层。
2. **`[事实 + 推断]` 产品定位存在明显的「隐性分裂」。** [AGENTS.md](../../../AGENTS.md) 明确将「TMDB 刮削/洗版重命名器」列为 Non-Goal，但源码中却投入了约 `11,660` 行领域代码（[vane-organizer](../../../crates/vane-organizer/src/lib.rs)）外加 14 个前端页面构建正则管道 + AI 兜底整理器，且默认配置与预设高度偏向番号/片商多版本归档。这使整理器陷入夹心层：主流影视用户因缺 TMDB 仍需依赖 MoviePilot/TMM；番号用户又受困于「仅支持 `KEEP` 不清杂项 + 需改环境变量开写入」的半残流程。
3. **`[事实]` Vane 真正稀缺、且在同类开源竞品中明显领先的壁垒只有三张牌，而不是功能数量：**
   - **真实客户端权限校验与多节点内容强隔离**（修复 Emby `/stream` 与 Jellyfin 匿名流越权，多 proxy/多实例隔离公共库与私密库）；
   - **官方 OpenAPI 优先 + 精细三通道配额治理**（P0 播放预留、Lavf 活跃转码提权、单飞直链缓存、双域熔断，面向 10 万级媒体库防封控）；
   - **Jellyfin 一等公民级协议实测**（不是 Emby 附属品，实测解决了 Jellyfin Web `Protocol=File` 直放、空库发现、HDR10 预热方言与 NFO Saver 边界）。
4. **`[事实]` 源码核查暴露出四类被「已有接口/已有设计」掩盖的严重断层：**
   - **云端删片自动清理在 115 生产中实质瘫痪**：[api.rs](../../../crates/vane-drivers/src/drive115/openapi/api.rs#L47-L99) 中 `object_presence` 永远只返回 `Present` 或 `Unknown`，永不返回 `Missing`，导致庞大的四门控清理与审批链路在 115 生产环境无法删掉任何一条已消失的 STRM。
   - **多项已写好后端 API 的核心能力缺少 Web UI**：核心卖点多 proxy 授权（`/api/v1/proxy-grants`）与外部生态联动所需的任务专用 Webhook 凭据（`/api/v1/sync-tasks/{id}/webhook-clients`）在前端均为零管理界面；初始化设密后无改密/重置入口（[password.rs](../../../crates/vane-server/src/admin/password.rs#L17-L66)）；「升级与备份」页（[NasMaintenance.tsx](../../../web/src/pages/settings/NasMaintenance.tsx#L6-L76)）实为纯文本手册下载。
   - **真实环境与主流播放器验收严重缺口**：[operations-p1.md](../../validation/client-acceptance.md#客户端兼容矩阵与验证边界) 显示 Infuse、SenPlayer、Fileball、Emby 官方端均为「待测」；[status.md](../../status.md) 显示当前 Beta 4 候选的真实 NAS 挂载、客户端直放、转码回源、外部通知、真实 AI、自动归档、24 小时长稳均未实测。
   - **多网盘扩展存在硬编码架构卡点**：[ids.rs](../../../crates/vane-core/src/ids.rs#L91-L103) 将 `FileId` 硬编码为 1–19 位纯数字，[driver.rs](../../../crates/vane-cloud/src/driver.rs#L64-L72) 仅支持 `offset: u64` 分页，直接阻塞 OpenList/夸克/阿里云盘等非数字 ID 网盘接入。
5. **`[建议]` 交叉评审结论**：[product-gap-analysis.md](../../roadmap.md#产品评审结论) 准确捕捉了「多输出离线补偿」「115 分享追更」「正向日常通知」「播放/下载细分规则」等真实点，但**整体严重高估了「STRM 地址迁移」「跨任务体检」「跨扫描逐片追踪」的优先级（将其列为 P0），同时系统性遗漏了上手门槛、115 删片清理瘫痪、Web UI 管理断层、过度工程化拖累、真实客户端验证空白以及多网盘底层架构阻塞**。建议大幅重排 P0 优先级，先收口真实可用闭环，再谈高级存量维护与扩展。

---

## 第一阶段：独立分析

### 一、产品定位

#### 1. Vane 实际解决了什么问题
- **`[事实]` 声明目标**：将网盘视频映射为本地受管 `.strm` 与可选附属元数据（NFO/字幕/图片），经由 Emby/Jellyfin 鉴权后单跳 HTTP 302 跳转至网盘 CDN 直链播放，转码请求透明回源媒体服务器，不消耗家庭 NAS 上行带宽，且不修改非 Vane 托管文件（[README.md](../../../README.md)、[AGENTS.md](../../../AGENTS.md)）。
- **`[事实]` 源码实际额外承担的问题**：
  1. **多 Emby / 多 Jellyfin 内容隔离与多代理访问控制**（[proxy-grants.md](../../features.md#播放与隔离)、[library-materialization.md](../../features.md#受管文件与多目标输出)）：同一 115 来源可输出到互不干扰的多个 STRM 目录，并按独立代理节点（`vane proxy`）严格隔离实例和任务范围。
  2. **115 账号防风控与大库播放抗干扰**（[cloud-access.md](../../features.md#账号与资源)、[mediainfo-prewarm.md](../../api/emby.md#双端预热对照)）：通过官方 OpenAPI + 统一三通道配额治理 + MediaInfo 低速预热，解决 115 限流与 STRM 首播缺轨道信息问题。
  3. **非 TMDB 模式的 115 收件箱规则/AI 归档 + 简易云下载入口**（[inbox-organizer.md](../../features.md#整理归档)、[open115-offline-tasks.md](../../api/115.md#账号与云下载)）。

#### 2. 最适合哪些用户
- **`[推断]` 最契合的窄众画像**：
  - **深度 115 开放平台用户**（已有或愿意自行申请已获批的 115 开放平台 App ID），具备 1 万～10 万级存量视频；
  - **同时关注安全与内容隔离的进阶自托管玩家**：例如家里运行「家庭公共 Emby/Jellyfin + 个人私密/成人 Emby/Jellyfin」双实例，或向少数家人朋友（约 5 人并发）开放服务，明确要求防止 Emby `/stream` 越权、防止 Jellyfin 匿名拉流、防止误删本地既有影视盘和手工精修 NFO；
  - **已经有外部资源获取与刮削体系（如 MoviePilot / TMM / Emby 刮削插件 / MetaTube）**，或主要需要「番号/片商多版本规则归档」的 115 用户；
  - **具备一定 Linux / Docker Compose / PostgreSQL 运维能力**，习惯排查网络映射和权限问题。

#### 3. 用户为什么会选择 Vane，又为什么会选择其他产品

| 维度 | 用户选择 Vane 的理由 | 用户转向其他产品的理由 |
| --- | --- | --- |
| **安全与隔离** | `[事实]` 同类开源工具中极少见真正的 Layer-2 客户端令牌鉴权 + 多 proxy 节点严格隔离 + `dirfd`/`NOREPLACE` 本地非受管文件强保护。 | `[推断]` 单人自用家庭 NAS 用户并不觉得跨实例防越权是刚需，反而嫌严格模式下的 `resolver_host`/CIDR 配置太繁琐。 |
| **115 稳定性与 Jellyfin 支持** | `[事实]` 115 OpenAPI 为主、Cookie 仅作事件辅助；P0 播放预留防止后台扫描拖慢看片；对 Jellyfin 10.10 做了真实协议修复（非二等公民）。 | `[事实]` 必须自备已获批 115 App ID；无 115 目录树极速建库；生产环境云端删片自动清理长期关闭。 |
| **部署与生态门槛** | `[事实]` Rust 低内存常驻（正常播放/混合后台 core 仅约 20–35 MiB，单 proxy 约 14 MiB，[capacity-baseline.md](../../validation/capacity-baseline.md)）。 | `[事实]` 强制 PostgreSQL 18 双容器 + 初始化码 + 3 端口；仅支持 115 单网盘；无开箱即用的 MoviePilot/TG Bot/分享转存闭环；Web UI 缺关键管理入口。 |
| **全链路省心度** | `[事实]` 架构清晰无 `unsafe`、不乱改 NFO、预热和刷库边界诚实透明。 | `[推断]` 竞品（如 QMediaSync / MoviePilot+P115StrmHelper / FastStrm / SmartStrm）单容器 SQLite 几分钟跑通，直接带 115 目录树、分享转存、Emby 联动删、多网盘、入库推送和外置播放器唤起。 |

#### 4. 当前产品定位是否合理（含边界调整论证）
- **`[建议]` 核心定位「高可靠网盘 STRM 入库 + 鉴权 302 直链播放引擎（聚焦 Emby/Jellyfin）」本身非常合理且有稀缺价值，但当前实际研发边界与声明定位存在两处错位：**
  1. **收件箱整理器的边界失控**：[AGENTS.md](../../../AGENTS.md) 声明不做 TMDB 刮削/洗版重命名，却造了一个超过 1.1 万行核心代码的正则+AI 整理引擎，结果既无法满足大众影视用户（无 TMDB 识别剧集/中文译名/缺集），又抽走了核心入库/播放/多网盘的研发精力。
     - **边界决策与代价**：**不建议**扩成 TMDB 刮削器（代价极高：要维护 TMDB/TVDB/IMDB 匹配、剧集季集映射、洗版评分、NFO/海报写入，直接撞车成熟的 MoviePilot/TMM，且破坏不碰元数据写盘的安全基线）。**建议反向收口**：冻结整理器新特性扩张，仅补齐 `MOVE_TO_TRASH_DIR` 等最小闭环以服务存量番号/简单归档需求，把主流影视整理彻底交给上游（MoviePilot 等）并通过无摩擦 Webhook 承接。
  2. **「单一 115 网盘」的隐性边界需要松动（但坚持不做 FUSE/WebDAV 挂载与视频转码）**：
     - 保持不做 FUSE/WebDAV 挂载、不做视频流中转/转码、不做 Plex（短期）是正确的，可守住低资源与低风控优势。
     - **调整理由与代价**：仅绑定「自备 App ID 的 115 OpenAPI」将潜在用户池锁死在极小众群体，且面临 115 开放平台政策单点风险。引入 **OpenList（或第二主流网盘如夸克/123）作为读取/取链源** 的代价是重构 `FileId`（解除 1–19 位纯数字限制）、分页游标与认证模型（中等架构改动），但收益是立刻打通多网盘且复用现有物化/多目标/302/多 proxy 隔离引擎。

---

### 二、竞品选择与功能对比

#### 1. 竞品选取与一手资料依据
为覆盖真实 NAS 用户的全部替代选择，独立选取以下 5 个活跃竞品（注：以下竞品能力均基于其公开文档/仓库源码说明，**不将其宣传等同于同条件真机验证结果**）：

1. **QMediaSync**（原 `q115-strm`，Go + Vue，GPL-3.0）：最直接的开源一体化竞品，支持 115 开放平台/百度/OpenList/CD2/NAS 挂载、STRM、元数据上传下载、内置 Emby 302 + UA 下载代理、SQLite/PostgreSQL 可选。
   - 一手来源：[GitHub - qicfan/qmediasync](https://github.com/qicfan/qmediasync) · [Wiki](https://github.com/qicfan/qmediasync/wiki) · [Releases](https://github.com/qicfan/qmediasync/releases)
2. **MoviePilot + P115StrmHelper**（Python，开源插件生态）：中文 NAS 影音自动化事实标准，集订阅/PT/BT/TMDB 刮削整理 + 115 目录树全量/增量 STRM + 115 生活事件 + 115 分享转存 + 302 重定向 + MediaInfo 提取 + Emby 联动删 + TG/企微交互。
   - 一手来源：[GitHub - jxxghp/MoviePilot](https://github.com/jxxghp/MoviePilot) · [GitHub - DDSRem-Dev/MoviePilot-Plugins](https://github.com/DDSRem-Dev/MoviePilot-Plugins)
3. **SmartStrm**（闭源 + Pro 授权，多网盘聚合）：覆盖 115/夸克/123/天翼/迅雷/OpenList/WebDAV 与 Emby/Jellyfin/Plex/飞牛影视，主打多网盘 STRM、302、TMDB 重命名、CloudSaver/QAS 联动与插件扩展。
   - 一手来源：[GitHub - Cp0204/SmartStrm](https://github.com/Cp0204/SmartStrm) · [官方文档](https://smartstrm.github.io/)
4. **FastStrm**（Go + React + SQLite 单二进制，MIT）：专注 115 + Emby 的「小而美」直接竞品，主打扫码登录、115 生活事件秒级同步与删片、302 智能路由 + 115 CDN 故障/缺 UA 自动降级、Emby 网页一键唤起外置播放器、Emby for Kodi ISO 修复与 TG 入库合并通知。
   - 一手来源：[GitHub - wabisabi926/faststrm](https://github.com/wabisabi926/faststrm)
5. **OpenList + go-emby2openlist / embyExternalUrl**（模块化组合，Go / Nginx+njs）：最经典的解耦 302 播放方案，多云存储交给 OpenList，302 反代与客户端兼容/分流/外置播放器交给 `go-emby2openlist` 或 `embyExternalUrl`（含 `emby2Alist` / `jellyfin2Alist`）。
   - 一手来源：[GitHub - OpenListTeam/OpenList](https://github.com/OpenListTeam/OpenList) · [GitHub - AmbitiousJun/go-emby2openlist](https://github.com/AmbitiousJun/go-emby2openlist) · [GitHub - bpking1/embyExternalUrl](https://github.com/bpking1/embyExternalUrl)

#### 2. 真实使用场景功能对比矩阵

Vane 状态严格使用六态分类：`已完整实现` / `部分实现` / `已有设计但尚未实现` / `缺失` / `已实现但缺少真实环境验收` / `明确不属于产品目标`。

| 使用场景 / 能力项 | Vane 当前状态 | Vane 源码 / 文档依据 | QMediaSync | MP + P115StrmHelper | SmartStrm | FastStrm | OpenList + go-emby2openlist / emby2Alist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **一、部署与初始接入** | | | | | | | |
| 零外部依赖单容器部署（内嵌 SQLite） | **缺失** | [compose.yaml](../../../deploy/nas/beta4/compose.yaml) 强制独立 PG 18 + 4 卷 | 支持（默认 SQLite，可选 PG） | 依赖 MP 主程序 | 单容器 | 单二进制/单容器 SQLite | 多容器组合（OpenList + 反代） |
| 115 官方 OpenAPI 扫码授权 | **已完整实现** | [auth.rs](../../../crates/vane-drivers/src/drive115/openapi/auth.rs)（须用户自备已获批 App ID） | 支持（开源版亦需自备 App ID） | 支持 Cookie / OpenAPI | 支持 | 扫码（偏 Cookie/登录态） | OpenList 驱动支持 |
| 一次扫码双凭据（OpenAPI + 事件 Cookie） | **已实现但缺少真实环境验收**（新版） | [combined_auth.rs](../../../crates/vane-server/src/combined_auth.rs) | 无双凭据编排 | Cookie 为主 | 无 | 扫码登录 | 无 |
| 多网盘支持（夸克/天翼/123/百度/OpenList/WebDAV） | **缺失** | [enums.rs](../../../crates/vane-core/src/enums.rs#L73-L76) 仅 `Open115`；[ids.rs](../../../crates/vane-core/src/ids.rs#L91-L103) 硬编码纯数字 ID | 115/百度/OpenList/CD2/NAS | 115 专用（MP 支持多盘） | 115/夸克/123/天翼/迅雷/OpenList/WebDAV | 仅 115 | 通过 OpenList 支持数十种网盘 |
| 管理员改密 / 密码重置 | **已有设计但尚未实现** | [password.rs](../../../crates/vane-server/src/admin/password.rs#L27-L66) 仅首次设密；[usability-roadmap.md](../../roadmap.md#产品评审结论) 记为单独设计 | 支持 | 支持 | 支持 | 支持 | 配置文件管理 |
| 应用内备份 / 恢复 / 版本更新检测 | **部分实现** | [NasMaintenance.tsx](../../../web/src/pages/settings/NasMaintenance.tsx) 仅生成离线命令文本；CLI 含 `backup.py`/`verify-restore` | 基础配置导出/Web 管理 | MP 内置更新/配置管理 | Web 配置管理 | 单文件 SQLite 易备份 | YAML/配置文件易备份 |
| **二、内容获取与入库建库** | | | | | | | |
| 10 万级首次建库提速（115 目录树导出导入） | **缺失** | 仅 `list_dir` 分页 BFS（[api.rs](../../../crates/vane-drivers/src/drive115/openapi/api.rs#L104-L133)） | 宣称支持高速树同步 | 支持目录树导出/导入 | 支持任务扫描 | 全量+生活事件 | `local-tree-gen` 目录树生成 |
| 实时增量变化发现（115 生活事件 + 周期核对） | **已完整实现**（事件已验；轮转大库长稳待验） | [open115-events.md](../../api/115-events.md)、[library-reconciliation.md](../../features.md#目录核对) | 定时/增量同步 | 支持 115 生活事件 | 定时+本地监听+Webhook | 115 生活事件秒级同步 | 定时目录树同步 |
| 受管 `.strm` 与附属元数据下载（NFO/字幕/图） | **已完整实现** | [sync_options.rs](../../../crates/vane-library/src/sync_options.rs)、[library-materialization.md](../../features.md#受管文件与多目标输出) | 支持（且支持元数据回传网盘） | 支持下载与上传 | 支持 | 支持 | 仅目录树/STRM 或虚拟文件 |
| 非受管本地文件强保护（绝不覆盖/误删） | **已完整实现** | [fsops.rs](../../../crates/vane-library-adapter/src/fsops.rs)（`dirfd` + `NOREPLACE` + 强指纹） | 一般同步策略 | 一般覆盖策略 | 一般 | 三层删片保险 | 仅管本地树目录 |
| 同一来源多目标独立 STRM 输出（公共/私密分库） | **已实现但缺少真实环境验收** | [outputs.rs](../../../crates/vane-library-adapter/src/pipeline/outputs.rs)（且缺失败自动补偿队列） | 多任务配置 | 多目录映射 | 多任务配置 | 多监控路径 | 路径前缀映射 |
| 云端删片自动清理本地 STRM | **已有设计但尚未实现**（生产瘫痪） | 四门控与审批代码已写，但 [api.rs](../../../crates/vane-drivers/src/drive115/openapi/api.rs#L47-L99) 永不返回 `Missing`，生产自动清理关闭 | 支持同步清理 | 支持同步清理 | 支持同步清理 | 支持生活事件自动清理 | 同步目录树清理 |
| 115 云下载（离线磁力/ed2k/HTTP） | **部分实现** | [offline_tasks.rs](../../../crates/vane-drivers/src/drive115/openapi/offline_tasks.rs) 支持链接提交/列表/删记录；无 `.torrent` 上传、无选文件、未联调真实写 | 依赖外部工具 | 支持（配合 MP/插件） | 依赖转存工具 | 无内置离线 | 无 |
| 115 分享链接转存与剧集追更 | **缺失** | 源码无相关实现 | 无/依赖外部 | 支持分享转存+STRM | 配合 QAS/CloudSaver | 无 | 无 |
| 外部触发入库（MoviePilot / 转存机器人） | **部分实现** | 有 [ecosystem-triggers.md](../../guide.md#外部触发) 持久 API 和 Python 脚本；**但 Web UI 无法签发/撤销 Webhook Token**，且强制 `Idempotency-Key` 与上游原生 Webhook 不直接兼容 | 支持 Webhook 联动 | 原生内置于 MP | 原生适配 CloudSaver/QAS | 支持 Webhook | 需外部触发 |
| **三、整理与元数据** | | | | | | | |
| TMDB/TVDB 自动刮削、洗版与重命名 | **明确不属于产品目标** | [AGENTS.md](../../../AGENTS.md) | 支持（对接 TMDB/Fanart/AI） | 核心强项 | 支持 TMDB 智能重命名 | 不内置（靠 Emby 刮削） | 不涉及 |
| 收件箱正则管道 + AI 兜底归档 | **部分实现**（且缺真实 AI/NAS 验收） | [vane-organizer](../../../crates/vane-organizer/src/lib.rs)：仅 `KEEP` 可执行（`DELETE`/`MOVE_TO_TRASH_DIR` 被拦截），写开关默认关且需改环境变量 | 支持整理与仅整理模式 | MP 完整整理+清理 | 支持正则/插件改名 | 不内置 | 不涉及 |
| 元数据双向回传网盘（本地刮削上传网盘） | **缺失** | 仅单向下拉元数据，不回传 | 支持上传元数据到网盘 | 支持 | 部分支持 | 不涉及 | 不涉及 |
| **四、媒体服务器集成与 302 播放** | | | | | | | |
| Emby + Jellyfin 双服务器深度支持 | **已实现但缺少真实环境验收**（新版） | [kind.rs](../../../crates/vane-media/src/kind.rs)；已完成旧版 Jellyfin 10.10 / Emby 4.9 协议实测，Beta 4 真机待验 | Emby 主力，Jellyfin 兼顾 | Emby 主力 | Emby/Jellyfin/Plex/飞牛 | Emby 主力 | `emby2Alist`+`jellyfin2Alist`（`go-emby2openlist` 偏 Emby） |
| Plex / 飞牛影视支持 | **明确不属于产品目标**（Plex） / **缺失**（飞牛） | [AGENTS.md](../../../AGENTS.md) 明确不做 Plex | 无 | 支持 Plex | 支持 Plex + 飞牛影视 | 无 | `plex2Alist` 支持 Plex |
| 单跳 302 直链 + 转码透明回源 | **已实现但缺少真实环境验收** | [proxy.rs](../../../crates/vane-proxy/src/proxy.rs#L229-L747)；主力客户端（Infuse/SenPlayer/Emby App 等）均待真机验收 | 宣称支持 | 宣称支持 | 宣称支持（含 Pro 功能） | 宣称支持 | 成熟广泛使用 |
| 客户端真实权限校验（防 Emby/Jellyfin 越权） | **已完整实现** | [proxy.rs](../../../crates/vane-proxy/src/proxy.rs#L511-L647) Layer-2 预言机 | 一般代理转发 | 路径/Token 校验 | 一般 | 基础校验 | 多侧重路径直链 |
| 多 Proxy 节点独立授权与内容隔离 | **部分实现**（后端完备，**缺 Web UI 与真实多节点验收**） | [proxy_grants.rs](../../../crates/vane-server/src/admin/proxy_grants.rs) 有完整 API；前端无管理界面；真实 NAS 多节点待验 | 仅单代理 | 无多节点控制面 | 无 | 无 | 靠多份独立部署实现，无统一控制面 |
| MediaInfo 自动/定时低速预热 | **已完整实现**（旧版双端实测；新版未启用验收） | [mediainfo-prewarm.md](../../api/emby.md#双端预热对照)、[prewarm.rs](../../../crates/vane-media/src/prewarm.rs) | 支持入库触发提取 | 支持提取与上传 | 插件/任务辅助 | 依赖 Emby 自身 | 依赖 Emby 自身 |
| 115 UA 异常 / CDN 403 智能降级或 UA 代理 | **部分实现** | 仅支持人工静态配置 `playback_rules` 回源或 `direct_link_rewrites`（[playback_policy.rs](../../../crates/vane-core/src/playback_policy.rs)），无自动容错降级与 UA 代理 | 内置 115 下载链接 UA 代理 | UA 模拟 + 加密接口 | 内置处理 | 缺 UA 自动服务端代理 + CDN 故障自动降级 | 丰富 `routeRule` / 代理回退 |
| 播放/下载细粒度分流规则 | **部分实现** | 仅支持 `clients`/`UA`/`user_ids`/`CIDR`（[playback_policy.rs](../../../crates/vane-core/src/playback_policy.rs#L16-L26)），不区分播放与下载、不支持路径/码率/实例维度 | 基础规则 | 基础规则 | 支持规则 | 智能路由 | `emby2Alist` 规则极丰富（路径/码率/客户端/下载等） |
| BDMV 蓝光原盘目录 / ISO 特殊兼容 / 音频 STRM | **缺失** | [config.rs](../../../crates/vane-core/src/config.rs#L881-L888) 仅单文件视频扩展名，无 BDMV 目录处理、无音乐扩展名、[organizer-roadmap.md](../../roadmap.md) 明确 BDMV/ISO 留人工 | 支持多种格式 | 支持常见蓝光/原盘 | 支持 | 专项修复 Emby for Kodi ISO | 虚拟文件支持音乐/原盘 |
| 外部播放器一键唤起（Infuse/PotPlayer/MPV） | **缺失** | 未实现 | 无 | 部分支持 | 无 | Emby 网页详情页注入外置播放按钮 | `embyExternalUrl` 标志性功能 |
| **五、运维、通知与联动** | | | | | | | |
| 运维异常通知（7 种原生渠道） | **已实现但缺少真实环境验收** | [alerts.rs](../../../crates/vane-server/src/alerts.rs) 支持 Webhook/TG/飞书/企微/钉钉/Bark/Gotify；真实外部渠道待测 | 支持 | 支持 | 支持 | 支持 TG | 无 |
| 正向媒体通知（新片入库/多集合并/下载完成） | **缺失** | [alerts.rs](../../../crates/vane-db/src/repos/alerts.rs#L12-L19) 仅 6 类运维异常 + 整理异常，无任何成功入库通知 | 代理 Emby 入库/删除通知 | 完整带海报入库通知 | 支持 | 支持入库刮削后合并推送 | 无 |
| Emby 删片联动清理（本地/网盘） | **缺失** | 未实现（且 `AGENTS.md` 严控网盘破坏性操作） | 支持联动删网盘 | 支持深删联动 | 支持联动删除 | 支持三层保险清 STRM | 无 |
| Telegram 交互式机器人（发链接下载/查状态） | **缺失** | 仅单向告警推送 | 社区/联动 | MP 原生强交互 | 配合外部 | 通知为主 | 无 |
| 播放失败诊断面板与脱敏自检报告 | **已完整实现** | [playback-diagnostics.md](../../guide.md#首播记录) | 基础日志 | 基础日志 | 基础日志 | 实时任务日志 | 仅 Nginx/控制台日志 |

---

### 三、功能缺口分析

#### 1. 同类产品普遍具备、而 Vane 缺少的基础能力
1. **`[事实]` 生产可用的「云端删片 → 本地清理」闭环**：所有主流竞品都将网盘删片/洗版后自动移除失效 STRM 作为最基本同步语义。Vane 虽在 [deletes.rs](../../../crates/vane-library-adapter/src/deletes.rs) 与 [approval.rs](../../../crates/vane-library-adapter/src/approval.rs) 写了数千行宽限/预算/子树核对代码，但因 [api.rs](../../../crates/vane-drivers/src/drive115/openapi/api.rs#L47-L99) 永远不返回 `Missing` 且移除了 `skip_remote_recheck`，生产中实际完全无法清理失效文件。
2. **`[事实]` 多网盘或 OpenList 接入**：当前死锁在单一 `Open115`（[enums.rs](../../../crates/vane-core/src/enums.rs#L73-L76)），无法覆盖大量「115 + 夸克/天翼/123/OpenList」混合存储的 NAS 用户。
3. **`[事实]` 10 万级媒体库冷启动提速（115 目录树快速导入）**：大库用户首次建库走 `list_dir` 逐目录分页会消耗上万次请求并持续数小时；P115StrmHelper 等已普遍支持基于 115 目录树导出的分钟级初始化。
4. **`[事实]` 零门槛单容器部署选项**：强制 PostgreSQL 18 独立容器 + 双数据库角色 + 多卷，让习惯 SQLite 单容器「拉镜像 → 填端口 → 扫码就播」的普通 NAS 用户在第一步即流失。
5. **`[事实]` 正向入库通知与基础账号安全维护**：缺少「新片入库/剧集更新合并」正向推送，且管理后台连**修改密码/忘记密码离线重置**都尚未实现（[password.rs](../../../crates/vane-server/src/admin/password.rs)）。

#### 2. 已存在但实际使用流程不完整的功能
1. **`[事实]` 多 Proxy 节点授权（有后端无前端）**：后端完整实现了 `/api/v1/proxy-grants` 系列接口（[mod.rs](../../../crates/vane-server/src/admin/mod.rs#L507-L517)），但前端 `web/src/` 中**完全没有节点授权管理页面**（[SettingsPage.tsx](../../../web/src/pages/SettingsPage.tsx#L110-L154) 只能只读看在线节点），管理员必须手敲 `curl` 或 CLI 才能签发和轮换多节点凭据。
2. **`[事实]` 外部 Webhook 生态接入（有联调页无发证页，且契约过严）**：后端有 `/api/v1/sync-tasks/{id}/webhook-clients`（[mod.rs](../../../crates/vane-server/src/admin/mod.rs#L499-L505)），前端 [SettingsPage.tsx](../../../web/src/pages/SettingsPage.tsx#L166-L200) 也做了「定点入库联调」表单，却**没有提供创建/查看/撤销 Webhook 凭据的界面**；且强制要求调用方自行维护持久化 `Idempotency-Key` 请求头（[ecosystem-triggers.md](../../guide.md#外部触发)），导致 MoviePilot 等主流工具不写中转脚本根本无法直接接入。
3. **`[事实]` 收件箱整理归档（只搬不扫，双锁阻拦）**：只允许 `KEEP` 执行，无法将残留广告小视频、`.txt`/`.url` 与空文件夹移入回收目录（`MOVE_TO_TRASH_DIR` 仅能预演不能执行，[inbox-organizer.md](../../features.md#整理归档)），长期运行后 115 收件箱垃圾堆积；且首次开启整理写入需手动改 `compose.yaml` 环境变量并重建容器，再进 Web 二次开启。
4. **`[事实]` 云下载（只管提交链接，不管种子和下载后追踪）**：支持批量磁力/ed2k/HTTP，但不支持上传 `.torrent` 种子文件、不支持选文件、且任务列表中无法看到该下载最终是否成功归档与生成 STRM（[open115-offline-tasks.md](../../api/115.md#账号与云下载)）。
5. **`[事实]` 备份与升级维护（假向导，真说明书）**：[NasMaintenance.tsx](../../../web/src/pages/settings/NasMaintenance.tsx) 实质上只是展示一串 SSH/Docker/Python 命令并支持下载 `.txt`，既不能在页面检测新版本，也不能触发安全逻辑导出。
6. **`[事实]` 多目标 STRM 输出（断线漏发无自动补偿）**：[outputs.rs](../../../crates/vane-library-adapter/src/pipeline/outputs.rs#L6-L15) 在周期目录轮转时不分发多输出，且目标忙或离线失败时只记一条 `WARN` 日志，缺少持久补偿队列。

#### 3. 直接影响用户采用或长期使用的缺口
- **阻碍「首日采用」（装不上 / 播不了）**：
  1. 强制自备已获批 115 开放平台 App ID（普通用户无开发者资质即被一票否决）；
  2. PostgreSQL 18 双容器 + 三端口 + 严格 `resolver_host`/CIDR 配置的认知门槛；
  3. 缺少真实主流客户端（Infuse / VidHub / SenPlayer / Emby 官方端 / Apple TV / Android TV）的实机验证与 115 CDN 403/UA 异常自动兜底。
- **阻碍「长期留存」（越用越脏 / 越用越累）**：
  1. 115 删片/洗版后本地僵尸 STRM 永不自动清理；
  2. 收件箱整理 `KEEP` 导致网盘空目录与广告杂项越积越多；
  3. 10 万级物化阶段的内存飙升（`300+ MiB`）与播放尾延迟抖动（`+150 ms` p95，[capacity-baseline.md](../../validation/capacity-baseline.md)）尚未根治且缺少 24 小时 NAS 长稳验证。

#### 4. 属于高级用户的需求
- 多 Proxy 跨主机/公网边缘节点部署与细粒度实例授权轮换；
- 按媒体实例、同步目录、码率、分辨率、请求类型（播放 vs 下载）精细化控制 302 分流与直链 CDN 域名改写；
- Prometheus `/metrics` 监控对接与自定义 QPS/后台并发配额调优；
- 外部已有 PostgreSQL 实例的受限角色分离部署与 `format 3` 冷备恢复演练；
- 本地私有化大模型（Ollama/vLLM）作为整理命名 AI 兜底。

#### 5. 竞品功能中没有必要跟进的
- **`[建议]` 不跟进 TMDB 刮削/海报墙/洗版重命名器**：这是 MoviePilot、TMM、Emby/Jellyfin 自身成熟的主战场，跟进只会把系统拖入无休止的规则与元数据泥潭，且背离「不改非托管文件」的核心优势。
- **`[建议]` 不跟进 FUSE/WebDAV 虚拟挂载与服务端视频中转/转码**：坚持纯 STRM + 单跳 302 才能守住 Rust 几十 MB 内存占用与低风控优势。
- **`[建议]` 不跟进高风险的「Emby 删片默认自动删网盘源文件」**：Emby 误操作或客户端 Bug 联动删除 TB 级网盘原片是极高危事故源；若未来做 Emby 联动删，也应仅限于标记/移除本地受管 STRM 或强二次确认。
- **`[建议]` 暂不跟进插件市场、通用资源搜索与 Plex**：维护成本极高且分散主线。

#### 6. 项目团队可能尚未意识到的重要需求（隐性盲区）
1. **`[推断]` 115 开放平台 App ID 的「获取门槛与政策单点风险」**：默认用户已有已获批的 115 App ID，但对绝大多数普通 NAS 玩家这是第一道高墙；且一旦 115 收紧开放平台配额或审核，无第二存储驱动（如 OpenList）的 Vane 将面临整体不可用风险。
2. **`[推断]` 反向代理前置环境（Nginx Proxy Manager / Lucky / Caddy / Cloudflare Tunnel）的「一跳接入体验」**：现实中大多数外网看片 NAS 用户前面都有 HTTPS 反代与 DDNS。当外网 HTTPS 域名指向 Vane 时，家用 IPv4/IPv6 双栈出口差异、`trusted_proxy_hops` 真实 IP 提取、`X-Forwarded-Proto`、WebSocket 透传和浏览器 CORS/Mixed Content 是极高频首播踩坑点，目前文档与自检几乎未覆盖。
3. **`[推断]` 「只生成 STRM、不强制接管 Emby 入口」的轻量模式需求**：部分用户已有成熟的 Nginx/`embyExternalUrl` 反代，未必愿意让全部流量切换端口进 Vane 代理；当前严格模式降低了渐进式试用的可能性。
4. **`[推断]` 115 多账号池 / 空间归档与跨账号切换的平滑性**：重度 115 用户常有老号空间满后开新号、主副号分库的需求；当前缺少跨账号配额总览与同内容源迁移指引。

---

### 四、差异化竞争力

#### 1. 真正值得保留和强化的优势
1. **`[事实]` 行业天花板级的安全与权限隔离模型**：Layer-2 客户端真实令牌权限预言机（[proxy.rs](../../../crates/vane-proxy/src/proxy.rs#L527-L647)），堵住 Emby `/stream` 与 Jellyfin 10.10 匿名流越权；多 proxy 独立节点授权 + 多目标输出随机播放引用（`output_play_keys`）实现家庭公共库与私密库硬隔离；`dirfd` + `NOREPLACE` + 强指纹保护本地非受管文件。
2. **`[事实]` 面向 10 万级大库的统一账号治理与播放优先架构**：`vane-cloud` 统一收口 `TokenOrchestrator`、三通道配额（P0 播放预留 / P1 增量 / P2 后台）、`Lavf/` 活跃转码提权、双域熔断与单飞直链缓存（[resolver.rs](../../../crates/vane-server/src/resolver.rs)）。
3. **`[事实]` 对 Jellyfin 与 MediaInfo 预热的真实协议级深耕**：实测并修复了 Jellyfin Web `Protocol=File` 直放退化转码问题（[jellyfin-web-playback.md](../../api/jellyfin.md#网页播放)）、空库发现扫描边界以及 Emby/Jellyfin HDR10 轨道方言与 NFO Saver 改写边界（[mediainfo-prewarm.md](../../api/emby.md#双端预热对照)）。
4. **`[事实]` 透明诚实的诊断体系与高质量 Rust 代码基座**：播放失败阶段归因面板（[playback-diagnostics.md](../../guide.md#首播记录)）、规则样例试跑、零 `unsafe` / 零 `.unwrap()`、严格的 Workspace DAG 依赖门禁（[workspace_dag.rs](../../../crates/vane-core/tests/workspace_dag.rs)）。

#### 2. 哪些技术投入能够转化为用户可感知的价值
- **高转化（用户直接感知「真稳、真快、真安全」）**：P0 播放预留 + 单飞缓存 + `Lavf/` 提权；Jellyfin Web 直放协商修复 + MediaInfo 低速预热；多目标输出 + 多 proxy 隔离；链路自检 + 播放失败原因翻译；非受管本地文件保护。
- **低转化（用户几乎无感，甚至产生负体验）**：凭据恢复日志的 8 接口复制/账本/处置状态机；恢复后多阶段手动确认开放写入保护；强制 PostgreSQL 18 双数据库角色与三卷权限隔离；整理器把 `KEEP` 执行包在双开关 + 全树基线 + 多态未知处置之下。

#### 3. 存在明显过度工程化的设计（源码级证据）
1. **`[事实 + 推断]` 凭据轮换恢复与备份恢复准入体系严重过度设计**：
   - 源码证据：[recovery_journal/service.rs](../../../crates/vane-cloud/src/recovery_journal/service.rs)、[token/recovery.rs](../../../crates/vane-server/src/token/recovery.rs)（834 行 + `catalogue.rs` 325 行 + `copy.rs` 374 行）、[admin/mod.rs](../../../crates/vane-server/src/admin/mod.rs#L626-L668) 中多达 **13 个 `/api/v1/recovery/*` 专用接口**（含 `credential_review`/`prepare`/`copy-review`/`copy`/`complete`/`settlement-review`/`settle`）。
   - 评估：对家用 NAS 影音工具而言，115 OAuth 令牌失效后手机扫码重授仅需 10 秒，本地 `.strm` 文件完全可幂等重建。为极低频边缘场景堆砌金融级崩溃一致性协议，既吞噬核心功能研发周期，又直接导致备份恢复体验过于复杂。
2. **`[事实 + 推断]` 强制 PostgreSQL 18 + 双角色运维模型对家用 NAS 过重**：
   - 源码证据：[compose.yaml](../../../deploy/nas/beta4/compose.yaml) 与 [database.md](../../database.md#部署与数据库身份) 要求独立 PG 18（强绑定 `uuidv7()`）、维护角色 `vane` 与运行角色 `vane_runtime` 分离、3 个独立凭据/数据卷、容器 root 启动迁移后降权至 UID 10001。
   - 评估：对 5 人并发、10 万行记录的家用 NAS 带来了显著的部署负担和约 240 MiB 数据库常驻内存，且不兼容 NAS 用户已有的 PG 15/16/17（Rust 侧 [ids.rs](../../../crates/vane-core/src/ids.rs#L238) 早已自带 `Uuid::now_v7()`）。
3. **`[事实 + 推断]` 整理器的安全护栏与实用价值倒挂**：
   - 源码证据：[vane-organizer](../../../crates/vane-organizer/src/lib.rs)（`11,660` 行）+ 后端适配器 + 14 个前端页面，构建了全树基线核验、逐修订审计检查点与四套只读核验服务，但最终只开放了「保留全部垃圾的 `KEEP`」且默认双开关关闭。

#### 4. 核心竞争力选择建议
**`[建议]` 核心定位一句话**：
> **「面向多库隔离与大库长稳的自托管网盘 STRM + 302 播放引擎——比同类更安全、更防风控、更懂 Jellyfin & Emby，且绝不破坏你的本地盘与网盘账号。」**

只集中兵力打磨三根支柱：
1. **最稳的 302 播放与多库隔离引擎**（主流客户端真机实测全绿 + 115/多盘 CDN 异常兜底 + Web 端开箱即用的多实例/多 proxy 管理）；
2. **最省心、最防风控的 10 万级 STRM 同步中枢**（115 目录树极速建库 + 事件实时增量 + 真正可用的安全删片清理 + 零摩擦对接 MoviePilot/转存生态 + OpenList 多网盘扩展）；
3. **不丢数据、不碰非托管文件的托底信任感**（保留高价值安全工程底座，同时削减用户无感的运维复杂度）。

---

### 五、演进建议（第一阶段独立方案）

#### 1. 独立优先级清单（P0 / P1 / P2）

##### P0（阻塞首日采用与日常闭环，必须优先完成）

| 优先级/事项 | 用户价值 | 使用场景 | 现有基础 | 实现成本 | 依赖条件 | 风险 | 最小验收标准 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **P0-1：真实 NAS + 主流客户端播放矩阵验收与 115 播放容错** | 确保「装好就能流畅播」，补齐当前最致命的信任空白，减少 403/黑屏/意外转码 | Apple TV（Infuse/SenPlayer）、iPad（VidHub/Fileball）、Emby 官方端、Jellyfin Web、公网反代（NPM/Lucky HTTPS）下直放、拖动、切音轨字幕、降码率转码回源 | [proxy.rs](../../../crates/vane-proxy/src/proxy.rs)、[playback_policy.rs](../../../crates/vane-core/src/playback_policy.rs)、[client-acceptance.md](../../validation/client-acceptance.md) | 中（真机验证 + 缺 UA/特殊客户端回源容错与反代指引） | 真实 NAS、Emby/Jellyfin、115 账号与 4–5 款真实客户端 | 客户端版本迭代快；跨出口 IP 导致 115 CDN 403 无法纯靠客户端规则解决 | 完成至少 5 款主流端真机验收记录；针对空 UA/已知不兼容端提供一键内置推荐回源规则与公网反代自检项 |
| **P0-2：打通云端删片后的受管本地清理闭环** | 解决长期使用后 Emby/Jellyfin 堆积僵尸 STRM 的核心痛点，兑现同步引擎基本承诺 | 用户在 115 删除影片、洗版替换或移动出同步目录后，本地失效 STRM 可按安全规则自动或一键审批清理 | [deletes.rs](../../../crates/vane-library-adapter/src/deletes.rs)、[approval.rs](../../../crates/vane-library-adapter/src/approval.rs)、[library-reconciliation.md](../../features.md#目录核对) | 低～中（协议对照验证 + 解锁 `Missing` 语义或提供「经完整观察+宽限后的显式人工核准清理」通道） | 第二 115 账号做 `430004` 权限对照；或产品决策允许管理员基于完整观察+二次确认手工核准删本地 STRM | 仅删受管 STRM、不删云端原片（可随时重建），但仍须严格守住非受管文件保护 | 真实 115 删片样本在满足 2 次完整观察+宽限或管理员显式批准后，本地受管 STRM 被安全清理、空目录回收、非受管 NFO/字幕零损、媒体库同步移除 |
| **P0-3：补齐控制台关键管理断层（Webhook 凭据 UI、Proxy 授权 UI、改密/重置、整理写入开关）** | 把已写好的后端能力真正交付给 Web 用户，消除「必须敲 curl 才能用」的割裂感 | 在 Web 端给 MoviePilot 签发/吊销 Webhook Token；在 Web 端新增/轮换多 proxy 节点授权；定期改密或忘记密码重置；无需改环境变量即可在 Web 安全授权整理写入 | 后端 [mod.rs](../../../crates/vane-server/src/admin/mod.rs#L499-L517) 路由已就绪；[password.rs](../../../crates/vane-server/src/admin/password.rs) 已有 Argon2 校验 | 低（前端 3 个管理页 + 后端改密接口 + 离线重置 CLI 命令） | 遵循现有 Admin 会话/CSRF 与明文一次性展示规范 | 密码重置须限本地 CLI/文件防未授权调用 | Web 端完成 Webhook Token 签发→联调→撤销；Web 端完成 Proxy 节点签发→轮换→旧节点 401；完成改密与离线重置测试 |
| **P0-4：降低首次部署与 10 万级冷启动门槛（115 目录树极速导入 + 放宽 PG 版本/简化单机默认体验）** | 降低首日流失率，把 10 万文件首次建库从数小时降到分钟级，减少 PG 18 排异 | 新用户接入已有 5–10 万影片的 115 盘；已有 PG 15/16/17 的 NAS 用户直接接入；单机单 Emby 用户免手配复杂 `resolver_host` | [open115](../../../crates/vane-drivers/src/drive115/openapi/mod.rs)、[migrate.rs](../../../crates/vane-server/src/migrate.rs)、[InitializationChecklist.tsx](../../../web/src/components/domain/InitializationChecklist.tsx) | 中（解除 SQL 对 PG 18 `uuidv7()` 的硬依赖改由应用生成 UUIDv7；接入 115 目录树导入；单机自动推导默认解析配置） | 验证 115 目录树导出文件格式与字段完整度 | 目录树导出文件可能缺少 `pick_code`/SHA1，需评估直接构造或仅用于目录发现 | 现有 PG 16/17/18 均可迁移启动；1 万～10 万文件样本库冷启动时间与 API 消耗显著下降并留存实测数据 |

##### P1（显著扩大用户群与日常留存）

| 优先级/事项 | 用户价值 | 使用场景 | 现有基础 | 实现成本 | 依赖条件 | 风险 | 最小验收标准 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **P1-1：解耦网盘抽象并接入 OpenList（或第二主流网盘如夸克/123）** | 打破单一 115 OpenAPI App ID 死锁，让 OpenList/夸克/天翼/混合盘用户都能用上 Vane | 用户既有 115 又有夸克/天翼/挂载盘，希望在一个控制台统一生成 STRM 并走同一套 302 代理 | [driver.rs](../../../crates/vane-cloud/src/driver.rs)、[strm.rs](../../../crates/vane-core/src/strm.rs)（`/p/{driver}/{play_key}` 已按驱动分片） | 中～高（须先重构 `FileId` 放宽非数字 ID、分页游标抽象 `PageCursor`、非 OAuth 凭据类型） | 完成 `vane-core`/`vane-cloud`/`vane-db` ID 与游标抽象改造 | 不同网盘无 `dir_ancestors`/`list_flat_recent` 需降级策略 | 接入 OpenList 适配器并通过目录浏览、STRM 物化、302 播放与多实例隔离集成测试，不影响 Open115 回归 |
| **P1-2：生态零摩擦联动与正向日常通知** | 与 MoviePilot / CloudSaver / QAS 无缝对接，并在手机收到「新剧第 X 集已入库」而非只有报错 | MoviePilot 整理完成自动通知 Vane 精准入库（免写 Python 脚本、兼容无幂等头模式）；新片入库/多集合并/云下载完成推送到 TG/飞书/Bark | [ecosystem-triggers.md](../../guide.md#外部触发)、[alerts.rs](../../../crates/vane-server/src/alerts.rs)（已有 7 种原生通知格式） | 低～中（为 Webhook 客户端增加可选上游兼容模式与内置时间窗去重；扩展正向通知模板） | 收集 MoviePilot / CloudSaver 真实 Webhook 载荷样例 | 兼容无幂等头时需服务端按 `(client_id, path, 时间窗)` 防风暴 | 使用真实 MoviePilot/CloudSaver 脱敏载荷完成免脚本联调；新片入库 1 分钟内收到合并后的正向通知且不泄露敏感路径 |
| **P1-3：整理归档最小闭环收口（`MOVE_TO_TRASH_DIR` + 云下载种子上传）** | 让已投入 1.1 万行代码的整理器真正能日常用起来，不再在收件箱留满垃圾空目录 | 归档完成后把广告小视频、`.txt` 和空源目录自动移至用户指定的 115 回收目录；云下载支持拖拽 `.torrent` 文件 | [config.rs](../../../crates/vane-organizer/src/config.rs#L8-L14) 已有 `MoveToTrashDir` 模型与预演；[offline_tasks.rs](../../../crates/vane-drivers/src/drive115/openapi/offline_tasks.rs) | 中（补齐移动残余文件/空目录的受控执行步骤与实测；补齐 `.torrent` 解析转磁力或上传） | 115 OpenAPI 移动/处理空目录实测证据 | 误移非空源目录风险（须坚持仅移入回收目录、绝不静默永久删除） | 预演与执行将杂项与空目录安全移入指定回收目录，异常中断可恢复且保留证据 |
| **P1-4：10 万级物化内存与播放抗干扰优化 + 多输出离线自动补偿** | 解决 10 万级全量物化期间 core 内存飙升至 300+ MiB 与播放 p95 抖动问题；保证多输出场景下某目录离线恢复后自动补齐 | 16 GB NAS 上 10 万影片日常核对/全量物化与 5 人并发播放共存；多目标输出 B 临时不可用恢复后自动补全 | [capacity-baseline.md](../../validation/capacity-baseline.md)、[outputs.rs](../../../crates/vane-library-adapter/src/pipeline/outputs.rs) | 中（消除 `live_local_paths` 全量 30 万行内存加载改为流式/分目录索引查库；为 `outputs.rs` 补持久待补偿记录） | 已有 `capacity.py` 100k 离线压测夹具与容器压测脚本 | 改动 SQL 索引与物化准备逻辑需严防破坏路径占用不变量 | 100k 全程物化短窗与全窗 p95 抗干扰双通过、core RSS 显著下降；多输出离线恢复自动补齐通过 PG 集成测试 |

##### P2（锦上添花 / 进阶与长尾需求）

| 优先级/事项 | 用户价值 | 使用场景 | 现有基础 | 实现成本 | 依赖条件 | 风险 | 最小验收标准 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **P2-1：115 分享链接转存与剧集追更** | 减少在 115 App/外挂工具与 Vane 之间切换，一站式追剧 | 粘贴 115 分享链接，选集转存到指定收件箱，并定时检测新集自动增量转存+整理+入库 | 已有账号访问、收件箱整理与持久入库交接 | 中～高 | 115 分享解析/转存接口稳定性与风控实测（部分接口可能依赖 Cookie） | 分享接口变动或风控导致封号/失效 | 真实样本完成解析→选集转存→新增集增量转存→去重→失效暂停告警 |
| **P2-2：播放与下载细粒度分流规则增强** | 精准控制大码率、特定库或下载请求走 302 还是回源 | 禁止某用户下载走直链、或指定某个媒体库/4K 高码率强制直链、低码率移动网回源 | [playback_policy.rs](../../../crates/vane-core/src/playback_policy.rs) 与规则试跑 UI | 低～中 | 需在代理层传递请求类型（`stream`/`download`）、`server_id`/`task_id`/路径元数据 | 规则复杂度上升需保持「权限优先于分流」 | 支持区分播放/下载与按实例/任务分流，试跑器与代理求值一致 |
| **P2-3：应用内一键逻辑备份导出与受管 STRM 批量改址** | 降低 NAS 换 IP 或常规备份的运维门槛，替代纯文本 `.txt` 手册 | 换路由/换内网段后按登记强指纹本地批量重写 STRM 头部，免重扫网盘；Web 一键导出脱敏配置/触发受控备份 | [strm.rs](../../../crates/vane-core/src/strm.rs#L151-L167) 已有别名指纹；[NasSettings.tsx](../../../web/src/pages/settings/NasSettings.tsx) | 低～中 | 保持非受管文件绝不覆盖 | 批量改写中断需幂等可续 | 换 IP 后本地预览影响数并仅改写强指纹匹配的受管 STRM，冲突文件原地保留 |
| **P2-4：BDMV 蓝光原盘目录与音频 STRM 支持 / 外置播放器快捷入口** | 满足发烧友蓝光原盘目录与无损音乐库需求 | 蓝光 `BDMV/STREAM` 最大 m2ts 识别或原盘适配；Emby/Jellyfin 网页端一键唤起 Infuse/PotPlayer | [config.rs](../../../crates/vane-core/src/config.rs#L881-L888)、[proxy.rs](../../../crates/vane-proxy/src/proxy.rs) | 中 | 需针对 Emby/Jellyfin BDMV 扫描行为单独协议验证 | BDMV 多段播放列表复杂；注入外部脚本有安全边界风险 | 蓝光目录样本正确入库起播且不污染非主视频片段 |

#### 2. 如果未来只能开发三个功能，选择哪三个？
**`[建议]` 严格按 ROI 与生存优先级排序：**
1. **打通「真实主流客户端验收 + 115 云端删片受管清理」的日常核心闭环**：这是媒体入库与 302 系统的底线生命线，让核心链路从「离线通过的原型」变成「真正可无人值守长期运行的成品」。
2. **解耦网盘抽象并接入 OpenList 适配器（同时补齐 115 目录树极速建库）**：打破单一 115 OpenAPI App ID 死锁，让潜在用户池扩大数倍，同时解决 10 万级大库冷启动痛点。
3. **补齐控制台管理闭环与零摩擦生态接入（Web 管理 Webhook 凭据 / Proxy 节点授权 / 改密 + MoviePilot 原生兼容 + 正向入库通知）**：成本最低、收益最直接，把已写好的后端强能力真正交付到 NAS 用户手中。

#### 3. 演进路线与架构支撑评估
- **三阶段演进路线**：
  - **阶段一（v0.5 正式版收口）**：完成 P0-1（真机矩阵与公网反代/UA 兜底）、P0-2（115 删片清理闭环）、P0-3（Web UI 管理断层补齐）及解除 PG 18 硬依赖；同时冻结 `recovery_journal` 与 `organizer` 复杂保护机制扩张。
  - **阶段二（v0.6 生态破圈）**：完成 P1-1（`FileId`/游标/凭据重构 + OpenList 驱动）、P1-2（MoviePilot/CloudSaver 免脚本联动 + 正向通知）、115 目录树极速导入与 P1-3（整理器 `MOVE_TO_TRASH_DIR` 收口）。
  - **阶段三（v0.7 大库稳态与精细化）**：完成 P1-4（流式/分目录物化根治内存与 p95 抖动 + 多输出补偿 + 24h NAS 长稳），再按需落 P2。
- **`[事实]` 可直接复用的架构**：Workspace DAG 模块边界（[workspace_dag.rs](../../../crates/vane-core/tests/workspace_dag.rs)）、`vane-proxy` + `vane-media`（`/p/{driver}/{play_key}.{ext}` 与 `output_play_keys` 天然支持多网盘）、`vane-jobs` 持久请求/事务交接、以及 `vane-library-adapter/src/fsops.rs` 受管文件安全落盘层。
- **`[事实]` 必须调整的 4 处架构约束**：
  1. **外部对象 ID、分页游标与认证模型泛化**：[ids.rs](../../../crates/vane-core/src/ids.rs#L91-L103) 的 `FileId`（1–19 位纯数字）、[driver.rs](../../../crates/vane-cloud/src/driver.rs#L64-L72) 的 `next_offset: Option<u64>` 与 [credentials.rs](../../../crates/vane-cloud/src/credentials.rs) 的 OAuth-only 假定必须解耦，否则无法接入非数字 ID 或非 OAuth 存储；
  2. **物化准备阶段去全量内存化**：消除全量读取 30 万条 `live_local_paths`（[capacity-baseline.md](../../validation/capacity-baseline.md) 实测 1.1–1.8s、RSS 峰值 300–367 MiB），改为分目录/数据库索引校验；
  3. **数据库版本解绑**：用应用侧 `Uuid::now_v7()` 替代 PG 18 原生 `uuidv7()` 强依赖，兼容 PG 15/16/17/18（短期优先于重写 SQLite 存储层）；
  4. **停止新增金融级恢复状态机**：新功能采用「明确报错 + 阻断写入 + 可一键重授/重建」的轻量安全模式。

---

## 第二阶段：交叉评审（对照 `docs/product-gap-analysis.md`）

### 一、一致的结论
1. **核心护城河一致**：均认定 **多实例/多节点内容隔离**、**后台任务与播放并发的配额预留**、**非受管本地文件强保护** 是 Vane 最值得保留的差异化壁垒。
2. **非目标边界一致**：均认同不做 TMDB 刮削/洗版重命名器、FUSE/WebDAV 挂载、视频流中转/转码、Plex、通用资源搜索、插件市场，以及默认不从 Emby 联动删网盘源文件。
3. **中长期缺口共识一致**：正向日常通知、生态工具原生回调验证、115 分享转存与追更、细粒度播放/下载规则、OpenList 等多存储扩展，以及真实 NAS/客户端验收仍待补齐。

### 二、不同意的结论（批判性推翻）
1. **不同意将「媒体库体检」「受管 STRM 地址迁移」「逐片追踪」列为 P0**：
   - **受管 STRM 地址迁移**是低频运维动作（换 NAS 内网 IP），且 Vane 已有历史别名机制托底（[strm.rs](../../../crates/vane-core/src/strm.rs#L151-L167)），列为 P0 属于脱离使用频率的伪紧急需求（明显受 `OpenStrm` README 亮点影响），应降至 **P2**；
   - **跨任务媒体库体检**在删片清理本身关闭（原文第 54 行亦写明「体检报告本身不授予删除权限」）的前提下属于「只展病不治病」，应降至 **P2**；
   - **跨扫描永久逐片追踪**属于在已有影片追踪与播放诊断基础上的锦上添花，应下调至 **P2**。
2. **不同意原文「现有架构已能承接大部分工作，暂未看到需要整体重构的功能理由」的乐观断言**：原文未核查源码中 `FileId(1..=19 数字)`、`ListPage(offset: u64)`、OAuth-only `Credentials` 对多网盘的硬阻塞，也未正视 `live_local_paths` 30 万行全量加载导致物化抗干扰失败的架构短板。
3. **不同意将「成套恢复准入 / 复杂中断恢复」无条件列为三大核心卖点**：普通请求幂等接续值得保留，但 13 个恢复端点与多步手动恢复准入对家用 NAS 属于明显过度工程化，是体验与研发效率的负资产。
4. **不同意被动接受「云端删片自动清理继续关闭」而不将其列入推进路线**：这会直接导致长期使用的媒体库堆积无法清除的僵尸 STRM。

### 三、被高估与被低估的功能

| 评估偏差 | 具体功能 | 说明 |
| --- | --- | --- |
| **被严重高估** | 受管 STRM 地址迁移（原文 P0） | 低频事件且已有别名托底，合理定位为 **P2**。 |
| **被严重高估** | 跨任务媒体库体检大盘（原文 P0） | 无法解决核心清理瘫痪问题，合理定位为 **P2**。 |
| **被高估** | 跨扫描永久逐片追踪（原文 P0） | 已有基础追踪与诊断，应降至 **P2**。 |
| **被高估** | 成套恢复准入作为差异化卖点 | 用户感知极弱、心智负担极重，应做减法。 |
| **被严重低估** | 云端删片后的受管本地清理闭环 | 原文未入排期，却是长期防脏盘刚需，应为 **P0**。 |
| **被严重低估** | 首次上手与冷启动门槛（115 App ID、PG 18、10 万级目录树导入） | 原文完全回避，却直接决定首日留存，应为 **P0/P1**。 |
| **被严重低估** | 多网盘 / OpenList 接入（原文 P2） | 打破单盘死锁与政策风险的关键，应提至 **P1 首位**。 |
| **被低估** | 真实客户端矩阵与公网反代/UA 异常兜底 | 原文仅一带而过，应列为明确 **P0** 交付项。 |

### 四、原文档遗漏的重要需求（及值得吸纳的亮点）
- **原文档遗漏的 7 项源码级缺口**：
  1. `webhook-clients` 与 `proxy-grants` 的 Web UI 管理界面缺失；
  2. 管理员改密与离线重置功能缺失（[password.rs](../../../crates/vane-server/src/admin/password.rs)）；
  3. 10 万级大库首次建库提速（115 目录树快速导入）；
  4. 115 App ID 准入门槛与强制 PG 18 双容器摩擦；
  5. 收件箱整理 `KEEP`-only 导致的垃圾与空目录堆积及环境变量双开关摩擦；
  6. 公网 HTTPS 反代拓扑（NPM/Lucky/Caddy/IPv6）与 115 UA/CDN 403 容错；
  7. 应用内真实维护能力（替代 [NasMaintenance.tsx](../../../web/src/pages/settings/NasMaintenance.tsx) 纯文本手册）与云下载 `.torrent` 上传。
- **原文档值得吸纳的 2 项真实亮点**：
  1. **多输出离线自动补偿**：源码 [outputs.rs](../../../crates/vane-library-adapter/src/pipeline/outputs.rs#L6-L15) 证实独立输出失败仅打 `WARN` 且无持久补偿，应在 **P1** 补齐；
  2. **播放规则区分播放与下载及按实例/任务细分**：源码 [playback_policy.rs](../../../crates/vane-core/src/playback_policy.rs#L16-L26) 证实当前尚未覆盖，应在 **P2** 吸纳。

### 五、原文档中缺乏证据的判断
1. **竞品样本偏差与浅层引用**：原文仅引用 `SmartStrm`、`OpenStrm`、`QMediaSync`、`emby2Alist` 的公开 README，遗漏了装机量最大的 **MoviePilot + P115StrmHelper** 与形态最接近的 **FastStrm**，亦未区分闭源/收费边界与 Jellyfin 实测深度。
2. **「架构无需大调」缺少源码核查**：未检查 `FileId`、`ListPage`、`Credentials` 硬编码及 `live_local_paths` 内存瓶颈。
3. **「Vane 已能完成主要步骤」过于乐观**：与 [status.md](../../status.md) 中「网盘与媒体服务使用模拟、真实 NAS 挂载与客户端播放待测」的现状存在落差。

### 六、最终修订优先级方案

| 级别 | 最终保留/纳入项 | 相比 `product-gap-analysis.md` 的核心调整 |
| --- | --- | --- |
| **P0（发布可用底线）** | 1. 真实 NAS + 主流客户端播放矩阵验收 & 公网反代/UA 异常兜底<br>2. 打通 115 云端删片后的受管本地清理闭环<br>3. 补齐控制台关键管理断层（Webhook 凭据 UI、Proxy 授权 UI、改密/离线重置、去环境变量化整理写开关）<br>4. 降低基础部署门槛（解除 PG 18 硬依赖兼容 PG 15+、简化单机默认解析配置） | 推翻原文 4 项 P0，全部改为阻塞真机可播、长期防脏盘、UI 闭环与首日安装的刚性任务。 |
| **P1（生态破圈与日常留存）** | 1. 解耦网盘 ID/游标/认证抽象 + 接入 OpenList 适配器<br>2. 115 目录树极速初始化建库<br>3. MoviePilot / CloudSaver 免脚本原生联动 + 正向日常通知（入库汇总/下载完成）<br>4. 整理器最小闭环收口（支持 `MOVE_TO_TRASH_DIR` 清理杂项与空目录，冻结其余扩张）<br>5. 10 万级物化内存与播放抗干扰根治 + **多输出离线自动补偿**（*吸纳原文*） | 上提多存储扩展与冷启动，吸纳原文多输出补偿与正向通知，将整理器从扩张转为收口。 |
| **P2（存量维护与进阶能力）** | 1. 115 分享链接转存与追更（*原文 P1 → P2，先用 P1 生态 Webhook 承接*）<br>2. **播放与下载细粒度分流规则增强**（*吸纳原文*）<br>3. 受管 STRM 批量地址迁移与跨任务异常体检（*原文 P0 → P2*）<br>4. 跨扫描持久化逐片追踪增强 & 应用内逻辑备份/版本检测（*原文 P0 → P2*）<br>5. BDMV/音频支持（按需验证） | 将低频运维工具、锦上添花追踪与外部已有成熟替代品的能力归位至 P2。 |
