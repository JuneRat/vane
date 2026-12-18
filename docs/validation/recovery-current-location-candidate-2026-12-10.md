# 父路径阻挡与当前位置处置的固定交付候选

2026-12-10。本批收拢 `19e757d` 父路径阻挡、`ed49e17` 当前位置核验和 `cca779d` v1/v2 处置备份回归。固定新候选执行完整隔离恢复矩阵；原 `78518eb` 及更早镜像的结果保留原批次。

## 固定构建输入

源码 `cca779da95ab977b0836cf6bfb3bed76cb7d06ac`；从干净 git archive 构建，归档 `/tmp/vane-current-location-final-h104rja7/source.tar`，SHA256 `b144736d79de928e5de0a0dd01d87502d4ed0f9f13fa334e7def31d48635215c`。工作区中 Rust/Cargo/SQL、前端源码/测试/资产及部署 Python 的源码指纹为 `10fe51bc239b46860158e204f048fcf48c9a0a749e44d3e7f3b532c75d884280`，完整门禁与实际演练前后核对一致。

原 Dockerfile SHA256 `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc`；实际配方 `/tmp/vane-current-location-final-h104rja7/Dockerfile.two-jobs` 只在 build 环境增加 `CARGO_BUILD_JOBS=2`，SHA256 `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8`。归档源码保持，不启用 test-hooks，不修改 Cargo.lock 或迁移；沿用 0001–0037。

- 镜像：`sha256:6e1f222c807eba17db0d3500a6837f532ce79c2e34163e3679bf4859e9f57065`。
- 标签：`vane:recovery-current-location-final-cca779da95ab`。
- 架构：`arm64`。
- 版本：`vane 0.4.0-rc.8 (cca779da95ab977b0836cf6bfb3bed76cb7d06ac)`；OCI revision 与完整源码 SHA 一致。
- 构建：232.49 秒；结果 `/tmp/vane-current-location-final-image.json`，日志 `/tmp/vane-current-location-final-build.log`。

## 源码与原子提交验证

父路径阻挡的文件系统/实际 HTTP/PG、重启与整体开放范围保留[原子子批证据](recovery-parent-obstacles-2026-12-10.md)。当前位置的模式摘要、范围、故障回滚/取消、原 journal/claims、浏览器真实 HTTP/PG 与 38 项离线浏览器范围保留[原子子批证据](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/organizer-current-location-2026-12-10.md)。本候选相对 `ed49e17` 的前端源码、测试和资产零差异。

本次完整 fmt、Clippy、workspace、无 test-hooks 生产目标全部通过：665 项测试通过、423 项默认忽略，11 组 doc-tests。新增实际镜像预验覆盖 12 个执行、6 份处置、v1/v2 及损坏拒绝，详见[备份回归证据](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/organizer-current-location-backup-2026-12-10.md)。下节再对当前固定 ID 完整复验，不借前代镜像结果代替。

## 实际 Compose 与 HTTP 资产

实际 `docker-compose.yml` 派生独立项目，未发布端口，测试网络无 egress；新卷、一次性 migrate、受限 vane_runtime 登录/健康、运行容器仅持自身 DB 口令、key-only 测试备份、旧命名卷重建保留原口令/数据、维护身份 pg_restore/重授权、离线 held 保护及受限重启均通过。1 项、0 失败/跳过，18.95 秒。

通过内部 PostgreSQL 容器的 HTTP 客户端读取当前 Vane 的 `/assets/app.js`，完整 598245 字节，SHA256 `83b43a5c7c2818ec883c9d1e41a36faa21c4105038ff0e2e3fe71ddc5567249a` 与提交资产一致。结果 `/tmp/vane-current-location-final-runtime-results.json`，日志 `/tmp/vane-current-location-final-runtime.log`。

## 当前镜像完整恢复矩阵

全部命令固定使用上述镜像 ID 和完整 revision，`CARGO_BUILD_JOBS=2`、locked/offline 串行执行；源码指纹在每组前后不变。Compose 每项独立项目，凭据/媒体通过隔离 `vane-redesign58-01a25647` 为每个场景创建独立 UUID 数据库与目录。

| 检查 | 实际结果 | 耗时 |
| --- | --- | --- |
| `backup_drill -- --ignored --test-threads=1 --nocapture` | 4 项通过、0 失败/忽略；六 schema 升级/重启、0018–0021 只读核验、三密钥基础备份与 12 执行/6 处置恢复均通过 | 402.71 秒 |
| `pg_admin paired_backup_three_key_modes -- --ignored --test-threads=1 --nocapture` | 1 项包装，file/env/passphrase × Prepared/Partial/Full/Completed 共 12 场景通过 | 393.59 秒 |
| `pg_admin paired_media_three_key_modes -- --ignored --test-threads=1 --nocapture` | 1 项包装，file/env/passphrase 共 3 场景通过 | 85.46 秒 |

三组实际进程退出码均为 0，检查器核对精确数量、六个 schema 标记、整理处置标记、12/3 个恢复与 302 标记，不把零用例算通过。结果 `/tmp/vane-current-location-final-results.json`，日志 `/tmp/vane-current-location-final-{backup,credentials,media}.log`，脚本 `/tmp/vane-current-location-final-restore.py`。

dump/restore、只读 drill 和离线准备前后逐值保留原账号/配额/任务/请求/文件/迁移、未知整理/取消/claims/原审计与原同步运行；明确重新授权及登记处置按各自受检契约保存新事实，不改写原审计。v1 终止、v1 默认布局 review 与 v2 当前位置 review 经过受检还原。处置损坏版本/位置/hash、非法或越界位置和清单遗漏均拒绝；对应损坏核验保持只读。

成套数据盘实际 dump/restore 保留原 pending/tmp、准备、零/短前缀/完整尝试和历史终态，新 restore-id 与 fresh 同身份授权后接续原准备或终态，明确结算后再整体开放。媒体场景实际重建配置路径的根与文件对象，拒绝旧摘要，显式本地登记处置、凭据接续、重启核验及单跳 302 通过；原 STRM、普通媒体和非受管文件字节保持。外部网盘/媒体服务为离线 Mock，不能当作真实协议或解码证据。


## 交付边界

本批只固定本地未发布候选。实际对象与成套停写备份、运行身份、迁移/保护/重新授权/开放/小范围请求和播放、失败回退按[真实切换方案](../deployment.md#其他模板)执行。真实 RC8/Jellyfin/媒体盘与网盘未切换或写入。

当前位置只允许原扫描范围和已验证创建目录内的单个未决文件；任意偏离布局与无法确认目录仍保护。Missing 删除/回收/还原及权限对照、消失目录子树、性能/NAS 与实际切换继续保留。完整 R3 与 Goal 未验收完成。
