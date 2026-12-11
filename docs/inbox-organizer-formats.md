# 收件箱格式扩展：统一视频格式、字幕与多视频目录

2026-12-07，用户先选择 MKV + 字幕 + 多视频目录，随后明确所有预演支持的视频格式应统一执行，不再另设 MP4/MKV 白名单。本次为 RC8 发布后的本地开发增量，源码起点 `f438f8393ce389cbc0975d9b4dd9b9023905bda6`，版本字段沿用 `0.4.0-rc.8`，不代表已发布 RC8 资产包含本次功能。未部署、未发布新标签、未调用真实网盘写接口，生产 `VANE_ORGANIZER_WRITE_ENABLED=false` 保持不变。

## 行为范围

- KEEP 执行沿用预演快照的 `video_extensions`，默认 18 种视频扩展名及用户配置的其他扩展名统一处理。类型识别不区分扩展名大小写；保留原扩展名和精确大小写。
- 已绑定的 SRT/ASS/SSA/VTT/SUB/SUP/IDX 字幕跟随视频移动和改名，保留语言后缀与扩展名。视频、字幕均要求非空且有 SHA1。
- 多视频目录共用一个归档目录，逐个移动、按依赖顺序改名。最终名和原文件移入时的名称均检查冲突；循环改名在写入前拒绝，不引入临时名或批量请求。
- 沿用原预演字幕归属：同目录原视频基名精确匹配，可带既有语言后缀；单视频保留既有唯一字幕回退，多视频不猜测归属。未绑定字幕、杂项、小视频和原目录保留。
- 控制台区分“预演就绪”和“满足执行条件”，显示首个不可执行原因；选中统计和确认框分别显示视频、字幕数，写开关和后端支持列表共同限制执行。

例：一个目录中的 `part1-old.MKV`、`part1-old.chs.SRT`、`part2-old.mp4`、`part2-old.en.ass`，文件名管道删除 `-old` 后，归档为 `part1.MKV`、`part1.chs.SRT`、`part2.mp4`、`part2.en.ass`。孤立的 `orphan.srt` 和 `readme.txt` 原位保留。

## 日志与恢复

新建执行使用 journal `version=2`。历史 `version=1` 仍按小写 MP4、无字幕的旧规则重建，原命令、步骤和版本不变；未知版本拒绝。配置 `version=2` 与执行日志版本独立。数据库迁移仍到 0022，无迁移新增或改写。

逐文件回执、完整事实核验、未知结果停止、持久取消、原执行 ID 恢复和完成后同步交接均沿用原路径。字幕 move/rename 响应丢失后，只能凭完整事实确认原步骤效果，不重发请求；自动改名或内容变化停在 NEEDS_REVIEW。全部文件 VERIFIED 后才捕获同步交接。

新程序可读取两个版本；旧 RC8 程序不能读取新 version 2 日志。产生新日志后，回退须恢复匹配的旧库备份及密钥；不能只换回旧镜像。`verify-restore` 复用的只读检查器须核验日志、审计与交接，不推进状态或派发请求。

## 本地验证

| 检查 | 结果 |
| --- | --- |
| fmt、Workspace Clippy（`-D warnings`） | 最终源码通过 |
| 默认 Workspace Rust 测试 | 统一格式后的最终源码 452 项通过、258 项按约定忽略，0 失败 |
| PG18 整理执行与同步回归 | 统一格式后 7 项专项全部通过，含 AVI/自定义扩展名的 API 执行；前轮执行与同步交接回归 31 项、补充恢复 6 项通过，累计覆盖 33 个不同用例 |
| 前端 | typecheck、lint、build 通过，18 项离线 Playwright 全通过 |
| 布局与文档 | 390px/1440px 新计划截图已检查，无横向溢出；相关文档本地链接有效 |

前端构建仍有既有的单 bundle 超过 500 kB 提示。首次沙箱运行因 Chromium Mach 端口和 Wiremock 回环端口权限失败；浏览器与最终 Rust 门禁改在允许本机测试进程/端口的环境执行，不把环境限制记为功能通过。PG 各轮使用独立临时 PostgreSQL 18 容器，运行后均清理；没有连接生产库。

统一格式后的本机证据保留于忽略目录 `target/organizer-configured-formats-{clippy,rust,pg,web}.log`；前轮日志为 `target/organizer-formats-{clippy-final,rust-final,pg,pg-final,web}.log`。截图为 `target/web-console-review/organizer-formats-{390,1440}.png`，不作为发布资产提交。

测试源码：

- `crates/vane-organizer/src/execution_formats_tests.rs`：默认全部视频扩展名及自定义类型、混合类型、七种字幕扩展名、大小写与语言后缀、原杂项保留、每个检查点还原、v1 命令兼容、身份/KEEP 拒绝、链式与循环改名。
- `crates/vane-server/tests/pg_admin/organizer_formats.rs`：真实 PG18 与回环 HTTP Mock；配置扩展名经 API 执行与恢复、正常执行/审计/同步捕获、字幕 move/rename 丢响应恢复、部分完成后取消恢复、内容变化/自动改名停止、缺 SHA1 零写入、v1 日志原版本恢复，以及 v1/v2 的只读恢复检查。
- `web/tests/console.test.mjs`：视频/字幕统计、不可执行原因、关闭开关、混选禁用、确认取消无执行请求与 390px/1440px 布局。

复现时使用独立临时 PG18，将其地址设为 `VANE_TEST_DATABASE_URL`；不能指向生产数据库。外部 HTTP 全部为离线 Mock。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo test -p vane-server --test pg_admin organizer_execution_cases --locked --offline -- --ignored --test-threads=2
cd web
npm run typecheck
npm run lint
npm run build
npm test
```

## 尚未验收的范围

2026-12-12 已补[多视频、字幕与入库产物的组合回归](validation/organizer-multi-video-handoff-2026-12-12.md)，使用隔离 PostgreSQL 和协议 Mock。当前本地固定镜像已包含 version 2 执行器，三份真实 MP4 的[KEEP 归档](validation/organizer-live-handoff-2026-12-12.md)已完成；这些结果不扩展为真实多视频/字幕或改名的授权和验收，2026-12-07 的发布/部署边界保留其原批次范围。

执行路径按文件 ID 移动、按目标名称改名，不读取或解码视频内容；视频格式用于预演识别，不另外决定写入准入。每次写后仍核对精确名称、大小和 SHA1，结果偏离计划就停止。无需把逐种格式实测作为新增准入条件；历史真实样本范围仍按[协议记录](open115-organizer.md)如实保留，本轮没有新增真实网盘写操作。

全局写开关控制整个 version 2 执行范围，没有格式专属开关；后续可按需抽样检查上游行为，具体真实文件写入仍遵循用户授权范围。此次也未重做候选镜像的 pg_dump/pg_restore 全流程，仅验证共享只读恢复检查器与数据库往返；发布前仍需按[部署方案](inbox-organizer-deployment.md)完成匹配镜像的升级/备份/还原。删除、上传、批量写接口与额外清理模式不在本次范围。
