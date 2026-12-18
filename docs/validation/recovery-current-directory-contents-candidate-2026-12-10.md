# 有限非空目录处置的新固定候选

日期：2026-12-10。本批固定包含 `current_directory_contents`/v5 的新候选，完整源码 `9e0746678f9d9b754c8d62c9abc32f081bd078ca`。前代 `806a241` 的 v1–v4 证据保留在[目录位置候选](recovery-current-directory-location-candidate-2026-12-10.md)，不改记为新镜像结果。

## 固定输入

| 输入 | 实际值 |
| --- | --- |
| 完整 source revision | `9e0746678f9d9b754c8d62c9abc32f081bd078ca` |
| 本地镜像 tag | `vane:recovery-current-directory-contents-final-9e0746678f9d` |
| 不可变镜像 ID | `sha256:5b53a3b8406e9619877aaca13d9434f6c6065ccfc678f4f96ee0ecc2d6817d18` |
| 架构 / version | `arm64` / `vane 0.4.0-rc.8 (9e0746678f9d9b754c8d62c9abc32f081bd078ca)` |
| Rust/前端/部署源指纹 | `1ebba08d9cfdb70a4b2c935b2d36a77ec8c1e5946650ef108e6541636482e18d` |
| 干净 git archive SHA256 | `13458c6124740db58204ae61f8dea519be528eb11147525634d20439724be5d9` |
| 原 Dockerfile SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` |
| 实际独立构建配方 SHA256 | `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| HTTP app.js SHA256 / 大小 | `12e2976c937bfdfccb91f6b509ec3a04ec080657c8150169c8f1971e9c6f61eb` / 600358 bytes |

从干净完整提交的 git archive 构建，独立配方仅增加构建环境 `CARGO_BUILD_JOBS=2`，原仓库/归档 Dockerfile 未改。前后源码指纹与完整门禁匹配，image inspect 的架构/revision label 和实际 version 匹配。构建退出 0，耗时 396.71 秒；归档 `/tmp/vane-current-directory-contents-final-lwz05884/source.tar`，配方 `/tmp/vane-current-directory-contents-final-lwz05884/Dockerfile.two-jobs`，结果 `/tmp/vane-current-directory-contents-final-image.json`。

## 完整门禁与实际镜像矩阵

fmt、完整 workspace/all-targets Clippy（`-D warnings`）、无 test-hooks 生产 lib/bin 通过；工作区 684 成功/429 默认忽略、11 组 doc-tests 完成。前端与 v5 真实后端浏览器、领域及隔离 PostgreSQL 功能验证保留在[功能记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/organizer-current-directory-contents-2026-12-10.md)，本轮没有重复其独立功能场景。

| 同一固定镜像的检查 | 实际结果 | 测试执行耗时 |
| --- | --- | --- |
| 实际 Compose 身份/卷恢复与 HTTP 资产 | 1 项，0 失败/跳过；受限身份与实际 app.js 字节匹配 | 39.60 秒 |
| backup_drill | 4 项通过；六 schema 升级/重启、0018–0021 只读校验、18 执行/12 处置 v1–v5 还原 | 1045.67 秒 |
| paired_backup_three_key_modes | 1 包装，file/env/passphrase × Prepared/Partial/Full/Completed，12 实际场景 | 400.32 秒 |
| paired_media_three_key_modes | 1 包装，file/env/passphrase，3 实际场景 | 89.19 秒 |

三组 Cargo 串行使用同一固定 image ID、完整 revision 和已明确指定的隔离 PostgreSQL；全部使用 `CARGO_BUILD_JOBS=2`、locked/offline，实际进程退出码为 0，前后源码指纹一致：

```sh
cargo test -p vane-server --test backup_drill --locked --offline -- --ignored --test-threads=1 --nocapture
cargo test -p vane-server --test pg_admin --locked --offline paired_backup_three_key_modes -- --ignored --test-threads=1 --nocapture
cargo test -p vane-server --test pg_admin --locked --offline paired_media_three_key_modes -- --ignored --test-threads=1 --nocapture
```

检查器核对 4 项备份，0005/0013/0016/0018/0022/0033 六 schema 升级与重启，0018–0021 的只读恢复，以及 18 执行/12 处置 v1/v2/v3/v4/v5 标记和三密钥 12/3 个恢复开放及单跳 302 标记。原账号、配额、迁移、任务/请求、文件、未知整理 journal/hash/回执/取消/claims、审计和同步运行逐值保留；备份、restore、只读 verifier 与离线准备不改写原业务事实。

v5 夹具覆盖有/无 mkdir 原回执，以及原计划文件部分/全部成员，包括超安全整数精度的字符串大小。恢复重建领域资格；逐成员损坏连同处置审计一起改写，以及添加越界成员、正常排序并重算世界摘要，仍被拒绝。原 v1–v4 和受检范围恢复继续通过。

三密钥成套 `/data` 保留 pending/tmp、准备、零/部分/完整尝试及历史终态；新 restore-id、fresh 同身份授权、原准备/终态接续、明确结算、整体开放和 302 贯通。媒体演练在原配置名字下重建根/文件，拒绝旧摘要；原 STRM、媒体与外来字节保持，本地意向和凭据阻断分别结算，重启后重验才开放。

## 首轮失败与修正

首轮干净源码 `a37ac9c93ad55f7b1a23e9bee3f8e2582b86b7e9`，镜像 `sha256:76083e4f586374670eed5c5f3912c276c833b86c869e564628780da4b75eeafd`：Compose/HTTP 资产 1 项通过，backup_drill 3 成功/1 失败，实际退出 101。现代 v5 正向还原完成后，损坏证据构造对有原回执的目录再次传人工 ID，`ExecutionReview::scan_subject` 拒绝 `InvalidIdentity`。首轮不是完整矩阵通过。

修正按原身份来源传参数：Receipt 使用原回执，Operator 才传明确人工 ID，并排序伪造成员以检验真实成员资格。修正源码重新通过全部 Rust 门禁后提交为 `9e07466`；从新干净提交重建镜像，再执行上表完整矩阵。首轮原证据保留在 `/tmp/vane-directory-contents-first-a37ac9c-{image.json,runtime-results.json,runtime.log,results.json,backup.log,build.log,gates-results.json}`，新结果独立初始化，不混入旧 candidate。

本轮脚本 `/tmp/vane-directory-contents-candidate-build.py`、`/tmp/vane-directory-contents-candidate-runtime.py`、`/tmp/vane-directory-contents-run-stage.py`；矩阵检查 `/tmp/vane-directory-contents-matrix-record.py`。结果 `/tmp/vane-current-directory-contents-final-runtime-results.json`、`/tmp/vane-current-directory-contents-final-results.json`，日志 `/tmp/vane-current-directory-contents-final-{backup,credentials,media}.log`。表中三组 Rust 耗时来自测试输出，不含 Cargo 编译。Compose 使用独立 UUID 项目，凭据/媒体使用隔离容器的独立 UUID 库与临时目录。

交付文档复核覆盖 121 份文件、1318 个本地链接和 249 个章节锚点，全部通过；差异空白检查通过。本次归档只修改文档，沿用上述同源码门禁。

## 保留范围

本地未发布候选，真实 RC8、Jellyfin、媒体盘和真实实例未切换。上游为离线 Mock，不作为 Missing、真实 CDN/解码或 NAS 容量证据。v5 仅接受原位置与原计划文件子集，任意额外内容、子目录、整体偏离或无法确认身份继续保护；Missing 专用实验、消失目录子树及性能/NAS 见[当前剩余范围](../status.md#验收缺口与近期工作)和[切换方案](../deployment.md#其他模板)。
