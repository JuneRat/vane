# 三文件真实整理与入库刷新验证

日期：2026-12-12，时间均为北京时间。关联契约：[收件箱整理](../inbox-organizer.md)、[Open115 整理协议](../open115-organizer.md#当前原型-keep-真实交接2026-12-12)、[整理完成交接](../library-requests.md#整理完成交接r2)、[持久媒体刷新](../media-integration.md#入库完成后的持久刷新)。当前进度见[项目状态](../status.md)。

## 授权与运行基线

用户指定本地唯一 ACTIVE 115 账号的 `/vane-test` 三个文件，并批准具体预演：在 `/vane-e2e` 下分别建目录并移动原文件，采用 KEEP，保持文件名。范围为 3 次建目录、3 次移动、0 改名、0 删除；没有下载主视频、删除源目录或恢复文件至收件箱。三个文件总大小为 32,502,895,292 字节，约 30.3 GiB。

| 原文件 | 归档目标 | 新受管产物 |
| --- | --- | --- |
| `/vane-test/HND-723.mp4` | `/vane-e2e/HND-723/HND-723.mp4` | `/media/HND-723/HND-723.strm` |
| `/vane-test/IPZZ-266.mp4` | `/vane-e2e/IPZZ-266/IPZZ-266.mp4` | `/media/IPZZ-266/IPZZ-266.strm` |
| `/vane-test/START-257.mp4` | `/vane-e2e/START-257/START-257.mp4` | `/media/START-257/START-257.strm` |

本次使用真实 115、正在运行的 Vane、原 PostgreSQL、Jellyfin 和 NAS Emby。运行源码为 `f5b047a3182470e13ad829e24e1382cab4edbbf1`，image ID 为 `sha256:a24a852cd103263b4c949438da1d26e68ef8b418a28fda137954a99a7a5b0a55`；工作区父提交为 `044f7a9`。与[前批隔离贯通回归](organizer-library-media-handoff-2026-12-12.md)分别记录，不以 Mock 结果替代本批真实回执。

专用规则使用 VIDEO_STEM 空管道保留名称、默认 100 MiB 阈值、KEEP 和自动交接。规则 `01a26626-8b9c-7677-9678-6ab57fb04811` 保留；源、目标目录 ID 分别为字符串 `3581882742192735561`、`3573873981821813891`。

## 成套备份与写窗口

执行前正常停止 Vane，复制 `/data` 与 `/media`，使用 `deploy/backup.py` 创建 format 2 成套备份并校验实际 PostgreSQL dump。密钥模式为 file，dump SHA256 为 `c005b5afb12cd0df509505b48ca383e3105002b52bafed2e1311bb1f88954552`；本批没有执行备份还原。

仅以同一镜像重建 Vane 来切换 `VANE_ORGANIZER_WRITE_ENABLED`，窗口记录为 01:37:46 开放、01:39:45 关闭；关闭在 finally 中执行，健康及完整配置比较通过。Vane 容器 ID 因重建改变，原 PostgreSQL/Jellyfin 容器 ID 保持，原环境、挂载、网络、端口、运行身份和重启策略保持。01:45:39 最终观察仍确认 `write_enabled=false`、`held=false`、schema 0040；NAS Emby 和全部原绑定保留，自动 unlink 保持关闭。

## 整理与持久入库

批准的预演为 `01a26627-d05c-7f9b-91e5-ac6a4f26f628`，plan hash 为 `e274b2e9a6d2a852bb0dc3e246f2667efbbc8b2d4060c6885959b8520b2556c8`。写前重新预演的动作、源事实和摘要与批准版本一致；实际仅尝试一次 execute 受理，产生执行 `01a2662e-c998-7561-8f5b-87e80543a435`。六个动作全部 accepted、VERIFIED，执行 COMPLETED、revision 19；20 条审计 checkpoint 连续覆盖 0–19，无控制处置记录。原预演在数据库中只有一个执行。

上述结果证明六个计划动作完成并经过效果核验；本批没有独立统计底层 HTTP 的鉴权重放或其他尝试次数，不将六个动作写成物理 HTTP 写请求总数。

| 目录 | 原入库请求与同 ID 运行 | 完成时间 |
| --- | --- | --- |
| `HND-723` | `01a26630-697c-77a8-9a9e-d43a6a74bff6` | 01:39:45.252688 |
| `IPZZ-266` | `01a26630-6988-7279-95e0-026ede8c1e49` | 01:39:52.218438 |
| `START-257` | `01a26630-6989-700e-99ec-a88cddcc65cd` | 01:39:56.231828 |

三条请求均为 organizer 来源、固定原任务与归档目录，最终 succeeded；三个原 ID 运行均 COMPLETED。交接 captured，三项 ACCEPTED，无待执行 next_step。每个运行 `created=1`，`deleted=0`、`missing_advanced=0`、`fs_errors=0`、`download_failures=0`，且 `materialization_incomplete=false`。未修改请求、运行或刷新期限，也未重放整理执行。

## STRM 与原数据保护

三个新增 ACTIVE/VIDEO 登记的 file ID、大小、SHA1 与批准预演一致，远端和本地相对路径符合上表；新增 file ID 集合恰为三个批准样本。每份 STRM 为 45 字节，内容符合 `http://vane:19798/p/115/<play_key>.mp4`，无 query、fragment、首尾空白或多余换行。实际新增 STRM 路径集合恰为上表三项。

原 14 条媒体记录的 ID、账号/任务、驱动、file ID、play key、分类、远端/本地路径、状态、大小、SHA1 和 missing_scans 均保持；执行前 `/media` 中全部 14 个文件的 SHA256 与执行后一致。总登记为 17 条，新增登记和 STRM 各 3 条；Missing 记录仍为 0。原账号、任务、媒体实例、绑定及全部迁移校验和通过前后比较。

## 两台媒体实例的刷新结算

后台正常目录轮转在本批三条入库之后继续产生新刷新代次。最终两实例的共同代次为 `01a26632-0ce5-7479-9119-5b7427bfbebe`，来源为 scheduled，目标 `IPZZ-266`，原请求 succeeded、同 ID 运行 COMPLETED，完成于 01:41:31.350690。该代次不是本批 organizer 请求之一。

| 媒体实例 | 最近结果 | 结算与发送状态 | covered_before |
| --- | --- | --- | --- |
| `01a22d2c-c67f-7082-9c0c-057c26a4fd27` | accepted | generation = settled_generation；sending_generation / sending_at 均为空 | 01:42:17.962285 |
| `01a22edc-b75f-73d9-9dfe-2b628d4fed40` | accepted | generation = settled_generation；sending_generation / sending_at 均为空 | 01:42:19.979466 |

两实例的已受理覆盖时间均晚于三条 organizer 运行的最晚完成时间 01:39:56.231828，确认刷新覆盖本批入库。没有强制提前期限、重发刷新或停用 NAS Emby。

最初只读观察脚本要求最新 generation 必须属于本批 organizer 请求，尽管后续正常轮转已经 accepted 并结算，仍错误判为未完成。保留原观察证据后，将判断修正为原三请求/运行完成、最新代次已受理并结算、无发送标记，且 covered_before 不早于全部原运行完成时间；另外读取最新代次的请求来源、目标与运行结果。修正仅涉及私密观察脚本，没有修改生产代码、数据库状态或降低文件保护断言。

accepted 证明媒体服务已受理刷新，不证明三个条目均已被媒体库发现或完成客户端播放；本批不重复此前用户确认的播放实测，也不新增上述验收结论。

## 检查与证据边界

最终只读观察脚本退出 0，实际通过整理、交接、三请求/运行、STRM、双实例刷新、原数据及关闭窗口的全部断言；审计连续性另行校验通过。本批仓库只修改验证与进度文档，按 AGENTS.md 检查本地链接、章节锚点及差异，不重复 Cargo 门禁；前批 711 项工作区测试和 26 项专项保留其原版本与 Mock 范围。

私密脚本、前后基线、成套备份、原观察与修正后结果保存在 gitignored `target/organizer-live-vane-test-20261212/`，不提交凭据、配置、签名地址或原始上游错误。当前关闭的是这组三样本的真实 KEEP 归档与入库刷新验证；其他文件、改名/删除、多格式/字幕、未知写入处置、Missing 权限对照、自动清理、性能/NAS 和长稳均不由本批验收。
