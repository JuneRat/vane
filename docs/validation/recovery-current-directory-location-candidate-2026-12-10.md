# 目录受检当前位置处置的新固定候选

日期：2026-12-10。前代 `4fc0bfd` 之后，本批固定包含 `current_directory_location`/v4 的新候选，完整源码 `806a2412184191675c2ca73960baaef622ae7384`。前代证据保留在[目录名称候选](recovery-current-directory-candidate-2026-12-10.md)，不改记为新镜像验收。

## 固定输入

| 输入 | 实际值 |
| --- | --- |
| 完整 source revision | `806a2412184191675c2ca73960baaef622ae7384` |
| 本地镜像 tag | `vane:recovery-current-directory-location-final-806a24121841` |
| 不可变镜像 ID | `sha256:b8d860533d2cf0a01e83ee62733e0ce4b9c01bcb218ad25aa463ba8398c6c915` |
| 架构 / version | `arm64` / `vane 0.4.0-rc.8 (806a2412184191675c2ca73960baaef622ae7384)` |
| Rust/前端/部署源指纹 | `97d3f2e25842529f3a4dee75557fc1ba04a82dc9982dd71d039eee3cb4b88e88` |
| 干净 git archive SHA256 | `3ac5dc289d35d625229aaf5cc9a895825bbe743a4c79f51048795a2b87bbc76c` |
| 原 Dockerfile SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` |
| 实际独立构建配方 SHA256 | `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| HTTP app.js SHA256 / 大小 | `d508508b09a3f5b5822feebaf6f5b6007dd4919286053f3310fa3dbf778a45c5` / 599383 bytes |

从干净完整提交的 git archive 构建，独立配方仅在构建环境增加 `CARGO_BUILD_JOBS=2`；原仓库/归档 Dockerfile 未改。构建前后的源码指纹与完整门禁匹配，image inspect 的 arm64/revision label 和实际 version 匹配。构建退出 0，耗时 245.16 秒；归档 `/tmp/vane-current-directory-location-final-suzd5jwn/source.tar`、配方 `/tmp/vane-current-directory-location-final-suzd5jwn/Dockerfile.two-jobs`、结果 `/tmp/vane-current-directory-location-final-image.json`。

## 完整门禁与实际镜像矩阵

fmt、完整 workspace/all-targets Clippy（`-D warnings`）、无 test-hooks 生产 lib/bin 通过；工作区 678 成功/426 默认忽略、11 组 doc-tests，隔离整理 21、会话 8、恢复 47 项通过。领域 86、前端 typecheck/lint/build、完整离线浏览器 39 项及 v3/v4、有无回执四套真实 HTTP/PG 浏览器通过，断言见[功能验证](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/organizer-current-directory-location-2026-12-10.md)。

| 同一固定镜像的检查 | 实际结果 | 测试执行耗时 |
| --- | --- | --- |
| 实际 Compose 身份/卷恢复与 HTTP 资产 | 1 项，0 失败/跳过；受限身份与实际 app.js 字节匹配 | 20.31 秒 |
| backup_drill | 4 项通过；六种旧 schema 升级/重启、0018–0021 只读校验、16 执行/10 处置 v1–v4 还原 | 373.30 秒 |
| paired_backup_three_key_modes | 1 包装，file/env/passphrase × Prepared/Partial/Full/Completed，12 实际场景 | 349.61 秒 |
| paired_media_three_key_modes | 1 包装，file/env/passphrase，3 实际场景 | 83.82 秒 |

三组还原分别直接执行以下命令，使用上表固定 image ID 和完整 revision，以及已明确指定的隔离 PostgreSQL；未重新运行组合 runner：

```sh
cargo test -p vane-server --test backup_drill --locked --offline -- --ignored --test-threads=1 --nocapture
cargo test -p vane-server --test pg_admin --locked --offline paired_backup_three_key_modes -- --ignored --test-threads=1 --nocapture
cargo test -p vane-server --test pg_admin --locked --offline paired_media_three_key_modes -- --ignored --test-threads=1 --nocapture
```

实际进程退出码全部为 0。检查器核对 4 项备份、0005/0013/0016/0018/0022/0033 六 schema 标记、16 执行/10 处置 v1/v2/v3/v4 标记和 12/3 个恢复开放/单跳 302 标记。全部 Cargo 使用 CARGO_BUILD_JOBS=2、locked/offline 串行，前后源码指纹一致。

原账号、配额、迁移、任务/请求、文件、未知整理回执/取消/claims、原审计与同步运行逐值保留；dump/restore、只读 verifier 和离线准备不改写原业务事实。现代夹具保留 v1 无在途/默认布局、v2 文件位置、v3 目录名称，并加入有无回执 v4，分别在原已扫描目录和 VERIFIED 创建目录内观察空候选。33 类持久损坏和 10 表清单计数伪造拒绝，包括同步修改审计、重算 world 摘要、把候选置入 baseline 中未遍历归档目录的 v4 伪造，以及把 v4 改记为 v3；负向 verifier 仍保持只读。

三密钥成套 /data 保留 pending/tmp、准备、零/部分/完整尝试及历史终态，新 restore-id、fresh 同身份授权、原准备/终态接续、明确结算、整体开放和 302 贯通。媒体演练在原配置名字下重建根/文件，拒绝旧摘要，原 STRM、媒体与外来字节保持；本地意向与凭据阻断分别结算，重启后重验才开放。

运行脚本 `/tmp/vane-directory-location-candidate-runtime.py`；还原矩阵实际分三次运行上述 Cargo 测试，结果由 `/tmp/vane-directory-location-matrix-record.py` 核对，表中 Rust 耗时来自测试输出，不含 Cargo 编译，结果 `/tmp/vane-current-directory-location-final-runtime-results.json`、`/tmp/vane-current-directory-location-final-results.json`，日志 `/tmp/vane-current-directory-location-final-{backup,credentials,media}.log`。Compose 为独立 UUID 项目，凭据/媒体使用隔离容器的独立 UUID 数据库和临时目录。

交付文档复核覆盖 118 份文件、1293 个本地链接和 241 个章节锚点，全部通过；差异空白检查通过。本次归档只修改文档，沿用上述同源码门禁。

## 保留范围

本地未发布候选，真实 RC8、Jellyfin、媒体盘、网盘写入和真实实例未切换。上游为离线 Mock，不作为 Missing/CDN 网络/播放器解码或 NAS 容量证据。目录位置模式仅接受明确空目录在原完整扫描父范围或 VERIFIED 创建目录内变化；任意新增父目录、非空候选、整体偏离和无法确认身份继续保护。完整 R3、消失目录子树、真实切换及性能/NAS 仍按[项目状态](../status.md#验收缺口与近期工作)和[切换方案](../deployment.md#其他模板)推进。
