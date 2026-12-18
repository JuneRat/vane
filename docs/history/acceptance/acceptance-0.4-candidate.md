# 0.4 发布候选验收

> 历史记录：保留原批次的范围、判断和证据；其中“当前”“后续”及授权描述均指记录当时，不构成新的执行指令。当前开发方向见[项目状态](../../status.md)，索引见[历史记录](../README.md)。

本页前半部分保留 2026-12-04 的历史记录，后续发布准备与留存证据按日期另列。原批次范围为 115 事件运维补齐后的发布候选验证。历史批次版本为 `0.4.0-dev`，没有建立 `v0.4.0` 正式 tag。2026-12-07 的新候选单独记录于 [RC8 发布记录](../releases/release-0.4.0-rc.8.md)；[RC1](../releases/release-0.4.0-rc.1.md) 和 [RC2](../releases/release-0.4.0-rc.2.md) 的失败标签保留。各批结果仅适用于所列 revision；当前封板顺序与待办见 [路线图](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/planning/roadmap-0.4.md)。

新增的[收件箱规则整理与 KEEP 执行](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer.md)及迁移 0019–0022 不在本页历史候选镜像中；2026-12-07 已完成限定样本的真实 KEEP/同步交接/恢复验收，并纳入 RC2，生产整理写开关仍关闭。

后续新增的[脱敏播放访问日志](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p2.md#脱敏播放访问日志)不包含在本页 `43a622f` 候选镜像及导入包中；该功能需要从更新后的源码重新构建并部署，以下结果保留为原候选的验收记录。

## 候选来源

- 生产源码：干净提交 `43a622f188e0e46c4474d25cead85d5806986ac1`，从 Git 归档构建，排除本地配置和未提交文件。
- 目标镜像：`vane:candidate-43a622f-amd64`，`linux/amd64`。
- 本机镜像 ID：`sha256:5f21be3c9e4a2df1803121ba425a03593dbf869246b61af640a6daf20d138f1e`。这是本机镜像索引 ID，不作为已推送仓库的拉取 digest。
- 容器实测输出：`vane 0.4.0-dev (43a622f188e0e46c4474d25cead85d5806986ac1)`，没有 `dirty` 或 `unknown`。
- 构建方式：仓库 Dockerfile、锁定的 Cargo/npm 依赖，显式注入完整 revision；基础镜像仍按 Dockerfile 的标签解析，未声明逐字节可复现。
- 本轮后续修改仅为升级验收测试、CI 校验和文档，不修改镜像生产代码。

## 验收结果

- Docker 构建通过，镜像为 `linux/amd64`；镜像构建中的前端 typecheck/lint/build 通过。本机是 macOS arm64，amd64 容器由 Docker 兼容执行，不算 Intel NAS 真机验证。
- 最终验收代码的 `cargo fmt --all -- --check`、全工作区 Clippy（`-D warnings`）及离线默认测试通过：313 通过、155 忽略。新增镜像测试保持 `#[ignore]`，另行显式执行。
- 镜像集成测试 2 项通过。升级测试包含 **0005 → 0014**、**0013 → 0014** 两组，均由候选二进制执行迁移，验证所有迁移校验和、旧列和加密凭据保留、遗留 RUNNING 收敛为 ABORTED_ERROR；重启后再次核验。0013 夹具同时覆盖事件 Cookie、待核对提示、自动预热意向与持久化累计计数。
- 旧事件源的 25 小时缺口由候选服务的真实调度循环检出。健康检查早于首次 30 秒调度，测试在 75 秒期限内等待检测结果，不通过 SQL 人为设置 `coverage_gap`。
- 同一 amd64 镜像完成文件密钥、环境高熵密钥、口令三种备份/恢复模式；错误密钥、清单计数不符和损坏归档均拒绝。以上是另 1 项镜像测试内的三个场景，不重复累计为 3 项测试。
- 本轮补充的测试只使用独立内部网络、临时数据库/卷及测试凭据，结束后清理容器和卷；未修改已有部署。
- 可导入的镜像压缩包为 40,533,277 字节，附匹配的源码归档、Compose 镜像覆盖文件、版本清单与 SHA-256 校验清单。打包后的 Compose 已检查镜像/平台匹配，19798 和数据库不发布到宿主。

前一轮 152 项 PG、38 项浏览器和 19 项 Python 回归见 [运维记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p0.md#迁移与验收)；本轮镜像测试在独立 PG 18 容器执行，不把未设置数据库变量时的跳过算作实际数据库通过。

## 真机封板条件

以下项目需要 Intel NAS、真实 115 授权和实际客户端，容器/Mock 结果不能替代：

- [ ] 在目标 NAS 启动同一候选镜像，记录 CPU/内存、系统、Docker、Emby 版本与镜像 ID。
- [ ] 用小目录完成事件发现 → 入库 → Emby 刷库 → 新条目自动预热 → 授权 302 播放，检查音视频轨与 HDR 信息。
- [ ] 验证实际通知接收、事件 Cookie 失效处理、手动核对与重启恢复；不为此破坏日常使用中的授权。
- [ ] 按 [客户端检查表](../../validation/client-acceptance.md) 记录实际版本、多版本选择、字幕、下载、转码回源和出口变化结果。
- [ ] 根据实际通过范围整理正式验收与发布记录，再更新版本号和建立 `v0.4.0` tag。

自动化范围见 [升级说明](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/upgrade-0.4.md#候选镜像自动验收)，前一轮完整回归见 [115 运维闭环](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/operations-p0.md#迁移与验收)。


## 2026-12-05：多架构发布准备

生产代码基线为 `2b23eb4`，竞品/路线图核验提交为 `ac1073a`。新增 `.github/workflows/images.yml` 和 `deploy/release.py`，目标仓库 `JuneRat/vane`、镜像 `ghcr.io/junerat/vane`；候选使用完整 SHA 标签，安装包固定双架构 manifest digest。发布规则与首次安装见 [镜像部署指南](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/deploy-images.md)。

本地预检使用现有 `linux/arm64` 镜像 `vane:local-ui-2b23eb4`，版本输出为 `vane 0.4.0-dev (2b23eb4)`。这是新增测试的预检材料，不是新流水线的干净提交候选：

- Images/CI 的 actionlint 检查通过；Python 部署工具 29 项通过、1 项需镜像的测试默认跳过。另行设置镜像执行的真实 Compose 演练通过，验证新卷初始化、一次性 migrate、运行身份、在线备份、保留旧卷与密码的 PostgreSQL 容器重建，以及恢复后重新授权/启动。
- Web typecheck/lint/build 和 82 项浏览器测试通过，`web/dist` 无变化。
- 增强后的两项镜像测试通过：0005/0013/0016 → 0017 升级及重启；文件/环境/口令三种密钥恢复。逐值核对 App ID、115 user_id、授权会话身份、路由 revision，真实路由更新递增 revision，重启保持。
- 安装包回归验证源配置与打包后配置等价、两个服务同 digest、无 build、无本机环境值和绝对路径、无 `.env`/密钥、校验和匹配及拒绝覆盖；通用媒体目录使用显式 bind 类型，避免未展开变量被误判为命名卷。
- `cargo fmt --all -- --check`、全工作区 Clippy（`-D warnings`）、完整默认测试通过（385 通过、201 忽略）；另在一次性 PostgreSQL 18 中执行 199 项数据库测试，包含真实 94 秒的数据库恢复后代理健康过期/重启，以及受限角色迁移。两项镜像测试另行执行且通过，不把跳过计作实测。
- 远端候选 SHA、两架构结果和 GHCR digest 在实际完成后单独补录。未建立正式 `v0.4.0` tag，真机项目继续待测。


### 公开镜像交接状态

- `5cdf27242023dc125b501dfaa843cbb648cc50c9` 已推送到 `JuneRat/vane/main`；仓库默认分支为 `main`。
- 首次 CI 运行编号 `47536115210`：Rust、Web 和部署工具 job 成功；数据库 job 因两项旧测试将 Linux 纳秒时间戳与 PostgreSQL 微秒时间戳完全相等比较而失败。后续将 round-trip 夹具归一到微秒，保留完整相等断言，生产代码和数据库结构不变。精度修正后本地 fmt、Clippy、完整默认测试及 29 项 PG 回归再次通过；修正后的远端结果须重新确认。
- 首次手动调度 Images 返回 workflow 404；远端文件已存在，但工作流列表当时仅显示 CI。随后补入发布文件变更的 `main` push 验证触发；自动验证不会上传镜像，公开候选仍须 `publish=true`。
- 尚未取得双架构 GHCR manifest digest、安装包和匿名拉取成功证据。没有可宣称为已公开可用的镜像，也没有建立正式 `v0.4.0` tag。
- 用户自行在 NAS 试用；操作入口见 [公开镜像发布与 NAS 试用](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/deploy-images.md)。应先完成候选发布和 Public/匿名拉取验证，再执行安装步骤。

## 2026-12-06：留存候选证据补录

本次文档整理核对了本地留存的 `fff14fd` 候选 `image.json`、`SHA256SUMS`、安装归档及匿名清单读取记录。以下是既有产物的校验结果；本次没有重新请求 GHCR、下载镜像层或执行远端工作流，不据此声明当前远端可用性。

| 项目 | 留存值与本次核对 |
| --- | --- |
| revision | `fff14fd41292337e7c1c55445d607c82cd887bce` |
| 镜像身份 | `ghcr.io/junerat/vane@sha256:aadbc9947f55bb5ea2acd8ab5da99c7b40a1521eabd09b11b53c1c2d73815bc4` |
| 平台 | `linux/amd64`、`linux/arm64`；安装包旁的镜像元数据与匿名读取记录一致 |
| 安装归档 | `vane-deploy.tar.gz`；重新计算 SHA-256 为 `92f8cec75a0cc67f2c01d2aecccdc8bda6d87cdfd9c5c593ac1e5283b62af23f`，与留存 `SHA256SUMS` 一致 |
| 匿名清单记录 | 留存结果为 HTTP 200、`digest_matches=true`，digest 与上述镜像元数据一致；这是清单读取，不是完整镜像层拉取 |

留存来源为本地 `vane-analysis-fff14fd-release/vane-deploy-candidate-<上述完整 revision>/` 产物和 `vane-analysis-ghcr-anonymous.json` 记录；本表保存了其镜像身份、归档校验和及验证范围。此前“尚未取得 digest/安装包”保留为 12 月 5 日当时状态，不再作为全部候选的当前结论。

该 revision 早于 `914727a` 日常策略/迁移 `0018`、`4c7c1d8` 浏览器会话和 `6f93c25` 贯通回归，不能据此验收这些增量。完成已确认缺陷修复后仍须固定新候选，重新取得适用门禁、升级/重启/三种密钥恢复、双架构发布和匿名完整拉取证据，再以同一镜像身份执行既定 NAS/播放器/授权验收。没有新增真机通过结论，也未建立正式 tag。

## 2026-12-06：当前候选自动验收

用户确认本轮先跳过真机，继续自动验证与候选交付准备。NAS、五类播放器、手机扫码、真实账号云下载写操作和 AUD-14 目标容量测量继续待测；没有因此取消正式封板条件或新增真实兼容声明。

### 候选与验证范围

生产源码固定为干净提交 `c8178deffec6d544a4a1c5b880516bfb8cfb7adc`，从 `git archive` 构建两个架构，版本仍为 `0.4.0-dev`。范围包含迁移 `0001–0018`、日常策略、可撤销浏览器会话、真实后端贯通回归、账号事件累计统计修复及更新后的运维参考页。后续本轮修改为恢复测试夹具及验收文档，不修改该镜像的生产源码。

| 本地镜像 | 本地镜像索引 ID |
| --- | --- |
| `vane:candidate-c8178de-amd64` | `sha256:878ad5a98360ec5958533f90c013251521bca7c1f058186951e6b1f4b2bb95a2` |
| `vane:candidate-c8178de-arm64` | `sha256:2e06dc7d33658cd2cafb2abda9ea582e74ae6f35c1ebbc95506d603b1c0ba56b` |

两镜像的架构、OCI revision 标签和实际 `version` 输出均核对一致：`vane 0.4.0-dev (c8178deffec6d544a4a1c5b880516bfb8cfb7adc)`。以上是本地身份，不是可从 GHCR 拉取的 digest。

| 项目 | 固定基线与证据边界 |
| --- | --- |
| 镜像平台 | `linux/amd64`、`linux/arm64`；本地 macOS arm64 / OrbStack Docker 29.8.2，amd64 兼容执行，不算 Intel NAS |
| 数据库 | 本轮临时 PostgreSQL 18.6（`postgres:18-alpine`），迁移 `0018`；不连接已有部署 |
| 媒体服务器 | Emby 4.9.5.0、Jellyfin 10.10.7 为历史实测基线；当前候选仅有双方言协议夹具和真实 Vane 后端验证，不扩展软件版本支持声明 |
| 播放器 | Infuse、VidHub、SenPlayer、Fileball、Emby 官方端实际版本/平台均待测，沿用[客户端检查表](../../validation/client-acceptance.md) |
| 115 | 双凭据和云下载写操作使用离线夹具；真实手机流程和真实写操作本轮不执行 |
| NAS / 容量 | CPU、内存、系统、文件/目录规模、并发、长稳时长与资源阈值尚未固定；恢复真机验收时先确定，不默认容量达标 |

### 自动验收过程

- 两个平台均使用仓库 Dockerfile、锁定 Cargo/npm 依赖和完整 revision 构建；基础镜像按标签解析，未声明逐字节可复现。
- 初次三种密钥恢复测试发现夹具仍把排序后的设置首项当作 App ID；新增四组日常策略后首项变为 `direct_link_rewrites`，导致断言失败。修正为按 `open115_app_id` 键定位，同时核对五组设置数量，保留恢复前后的完整快照比较。此项是测试修复，未改动备份/恢复生产逻辑。
- 夹具修复提交 `21c3d43` 对上述 `c8178de` arm64 候选完成两项镜像测试：0005/0013/0016 → 0018 升级与重启，文件密钥/环境高熵密钥/口令三种备份恢复。校验所有迁移 checksum、旧列/凭据、遗留 RUNNING 收敛、事件缺口检测、预热和累计计数；恢复逐值核对五组设置、115 身份/授权会话和持久化路由修订，错误密钥、损坏归档及清单计数不符均拒绝。三种密钥模式包含在一项测试内，不重复计数。
- 生产 Compose 演练第一次 `up` 返回非零，原测试只保留 Python 异常，未保留子进程 stderr；诊断复跑通过，原始原因未定位。后续两架构结果单独记录，不把首次失败写为通过。
- 最终 amd64、arm64 各 1 项生产 Compose 演练通过：新卷初始化、一次性 migrate、受限运行身份、在线备份、保留数据卷与旧维护密码的 PostgreSQL 容器重建，以及 `pg_restore` 后重新授权和启动。测试使用独立内部网络和临时项目，结束清理容器/卷。
- 夹具修正后的 `cargo fmt --all -- --check`、全工作区 Clippy（`-D warnings`）及默认 Rust 测试通过：399 通过、214 按约定忽略。部署工具 29 项常规测试通过，需镜像的 1 项另按两架构执行。前端沿用 `c8178de` 修复批次的 93 项浏览器通过记录；本轮两个 Docker 构建又实际执行了 Node 24 下的 typecheck/lint/build，未重复宣称新的浏览器批次。
- 显式设置临时 PG、候选镜像、完整 revision、运行角色和恢复容器后，`cargo test --workspace --locked --offline --no-fail-fast -- --ignored --test-threads=4 --nocapture` 最终 **214 通过、0 失败、0 忽略**，包含上述两项镜像测试，不另重复累计。覆盖真实后端浏览器贯通、89 项管理 PG 回归（含策略/会话）、事件累计回归、受限身份迁移及数据库恢复后的 proxy 检查。后者真实等待 91 秒后健康为 503，重启后健康 200、使用恢复的路由；未用虚拟时钟替代。测试专用 PG 容器结束后删除，原部署未参与。

### 交付状态

本轮本地自动验收完成；源码与测试修复尚未推送，未运行新 revision 的远端 CI/Images，未发布当前候选或生成对应 GHCR 安装包。发布工作流要求从默认分支 `main` 构建候选，后续应先推送和审阅当前分支、通过 CI，再将确认后的提交纳入 `main` 并执行 `publish=true`。实际发布 SHA 的双架构构建、完整门禁、manifest/安装包和匿名拉取仍需由该次工作流重新取证，不将本地镜像索引 ID 填作仓库 digest。未创建正式 `v0.4.0` tag。

本地日志与安全元数据留存在 `/private/tmp/vane-candidate-c8178de-nwv38wo5/`：两个构建日志、`local-images.json`、fmt/Clippy/default-tests、最终 ignored-integration、两架构 runtime 日志，以及旧公开候选匿名下载与版本启动记录。临时路径不是长期分发入口，本页已保留源码身份、镜像身份、范围、结果及失败记录。

### 旧公开候选的在线复验

本轮实际查询 GitHub，确认 `fff14fd41292337e7c1c55445d607c82cd887bce` 的 CI `47541787997` 与 Images `47541862175` 成功，后者两个原生架构构建、复用 CI 和 publish job 全部通过。查询时远端 `main` 仍为该 revision。

对上节记录的 `sha256:aadbc9947f55bb5ea2acd8ab5da99c7b40a1521eabd09b11b53c1c2d73815bc4` 执行无登录 Registry 请求，完整下载并核验两平台清单、config 和各 4 个镜像层的 SHA-256/长度；amd64 共 42,746,336 字节，arm64 共 42,881,592 字节（各含 config）。另用空临时 Docker 凭据配置分别 `pull --platform` 并运行 `version`，均得到 `vane 0.4.0-dev (fff14fd41292337e7c1c55445d607c82cd887bce)`。完整 Registry 下载不依赖本机 Docker 层缓存；随后 Docker 拉取允许复用已校验的本地缓存。

这些新证据补齐旧候选的匿名完整获取与版本启动，不覆盖 `c8178de` 的发布，也不代表 NAS/播放器验收。旧安装包 SHA-256 沿用上节已核对值。

## 2026-12-06：本地部署 iPad 播放反馈

在上述自动化批次之后，本地部署已更新到 `0.4.0-dev` / `fa12521369ada11c3e04c46edd9a37603b0bb55d`。用户使用 iPad 浏览器与 VidHub 连接本机 Jellyfin 试播，反馈两端均可 302、本机没有大流量，记为本次样本的基础播放通过（用户实测反馈）。应用/OS 版本、量化流量、拖动续播、字幕、多源、下载与跨出口等完整用例待补，详情见 [客户端实测记录](../../validation/client-acceptance.md)。

该反馈属于 `fa12521` 本地部署，不扩展 `c8178de` 的自动化结果，也不代表 Intel NAS 或正式候选的完整封板验收。

## 2026-12-07：RC8 发布与本机升级

`v0.4.0-rc.8` / `d8da57abd8431a0388d97f3453557622f3af5299` 已完成全部基础与 PG18 251 项门禁、双原生架构构建恢复演练及 Images `47765429427`。RC8 标签对应提交的主分支 CI `47765429047` 的每秒 Cron 观察时钟断言失败，后续纯测试修正 CI `47769134702` 成功，分别留存。GitHub prerelease 与固定 digest 安装包已发布，`ghcr.io/junerat/vane@sha256:5269df733c35a68c92084eae5a3993b512971fb0bb08d76c5e206efbf9c5a949` 两架构匿名完整层校验、空凭据拉取和版本启动通过。部署归档 SHA-256 为 `b81317a1df579ea396d816f94d66135c3bf3ef2f27c5d4f1a440422a2324fa4b`。

本机已从 RC7 升级到 RC8，私有恢复点与原/新镜像还原、22 个迁移、旧记录、原卷、管理台及代理检查通过，整理写入显式关闭，未新增云端文件写操作。完整证据及旧候选失败/取消记录见 [RC8 发布记录](../releases/release-0.4.0-rc.8.md)。NAS、容量/长稳、播放器完整矩阵、手机扫码和云下载写入仍待验收；本记录不宣告正式 0.4 封板。
