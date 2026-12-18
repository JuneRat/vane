# 多视频与字幕的整理入库交接

日期：2026-12-12。关联[整理契约](../features.md#整理归档)、[格式扩展](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/inbox-organizer-formats.md)、[整理完成交接](../features.md#入库请求)。接续[双重启与媒体刷新贯通](organizer-library-media-handoff-2026-12-12.md)，补齐多视频和字幕实际物化这一组合；不重新开发已有规则、执行或恢复功能。

## 本轮范围

规则编辑、正则试跑、预演、显式执行、进度/审计、取消/恢复、冲突、杂项保留均已有实现与有效回归。既有格式用例到整理完成及交接捕获为止，既有双重启用例使用两项无字幕视频。本轮增加 `multi_video_subtitles_materialize_from_one_handoff_and_preserve_residue`，串起同目录多视频/字幕与实际入库产物，复用原格式夹具。

使用专用 PostgreSQL 18、真实 App 与离线 Open115 写协议/字幕下载 Mock；默认标记 `#[ignore]`。只增加测试，无生产代码、配置、接口或迁移变更，没有真实网盘写入或运行镜像替换。

## 贯通证据

| 阶段 | 断言 |
| --- | --- |
| 规则与预演 | 目录名为共同目标，视频管道去除 `-old`；两个视频与两个精确绑定字幕均受支持，保持扩展名/语言后缀 |
| 显式执行 | 1 次 mkdir、4 次 move、4 次 rename，共 9 次 Mock 写请求，全部效果核验后 COMPLETED；随后关闭夹具写开关 |
| 持久交接 | 一个归档目录只产生一个 organizer 请求；请求与运行使用原 UUID，最终 succeeded/COMPLETED |
| 入库物化 | 生成 `collection/clip-a.strm`、`clip-b.strm` 和 `clip-a.chs.srt`、`clip-b.en.ass`；两视频 STRM 保持不同播放身份，两字幕的长度、SHA1 与下载字节一致；无下载失败或物化不完整 |
| 杂项与文件保护 | 原收件箱目录保留，孤立字幕 `104` 与说明文件 `105` 原位保留；非受管 `manual-note.txt` 字节保持，不把杂项下载至媒体目录 |
| 媒体交接 | 两台绑定实例分别产生原运行代次的 pending 刷新意向；媒体 worker 暂停时没有 HTTP；该状态不算 accepted 或 discovered |
| 去重 | 重复 dispatch 不新增请求、运行或整理写入，产物字节保持 |

两实例实际刷新与重启去重沿用[已有贯通证据](organizer-library-media-handoff-2026-12-12.md)；三份真实 MP4 的发现结果另见[真实发现记录](media-discovery-prewarm-2026-12-12.md)。本测试没有调用客户端播放或预热，不将 Mock 接口回执写成真实媒体发现。

## 验证与初轮失败

最终 Rust 输入的完整门禁与本批整理专项通过：

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出 0 |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | 退出 0 |
| `cargo test --workspace --locked --offline` | 711 项通过，468 项环境用例默认忽略；11 组 doc-tests 完成 |
| `pg_admin organizer_execution_cases::formats::` | 实际 7 项通过、0 忽略 |
| `pg_admin multi_video_subtitles_materialize_from_one_handoff_and_preserve_residue` | 实际 1 项通过、0 忽略 |

专项均显式执行 `-- --ignored --test-threads=1 --nocapture`，使用随机回环端口的临时 PostgreSQL；每个用例使用独立数据库，脚本 finally 清理本批容器。没有将缺环境或零项筛选算作通过。最终 Rust/Cargo 输入 SHA256 为 `beb3c666f59159aedff8020d57a405197ff5759d54f93114cbc496b753a672b3`，包含同期独立 proxy 测试增量；全部门禁和专项对应这一输入，不复用初轮失败前的指纹。

首轮新夹具为两个媒体实例使用同一名称，被既有唯一约束拒绝；改为按方言区分名称。第二轮只等运行终态/任务解锁就查询请求，观察到请求仍为 Running；增加对原请求独立结算的有界只读等待后单项通过。没有改动生产生命周期、数据库期限或状态，没有降低终态断言。初轮日志保留，不计为通过。

私密检查结果、最终 Rust 输入指纹及初轮失败在 gitignored `target/business-closeout-20261212/`。真实多视频/字幕网盘写入仍需具名授权，不将既有三文件授权扩展至其他样本。未知处置、Missing、自动清理和容量维持各自边界。
