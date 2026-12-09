# Library 物化正确性保护验证

日期：2026-12-09。基线 `470e297`；仅离线 Mock、临时文件和专用空白隔离库，不操作真实实例。行为见[物化契约](../library-materialization.md)。

## 范围与故障断言

- 内容已落地但事实更新或身份采用 CAS 失败：保留旧事实及重试信号，记录未完成且不推进水位；重试能够核验已落地新字节。
- 同 ID 视频与元数据分类变化：在改名、解除冻结及下载前阻止，保留原登记、路径和字节；DELETED 复用也不绕过。
- 下载长度或 SHA1 不符：已有行保留旧内容及事实，新行保留未完成意向、不写入错误字节；正确响应重试可完成。
- WRITING 旧 STRM/带 SHA1 元数据：先证明旧内容归属并 CAS 结算，后应用新事实；结算 CAS 失败没有后续内容效果。外来内容仍保持不覆盖。

首轮隔离同步 65/66 通过：旧首扫图片夹具声明了全 `c` 的占位 SHA1，与其 1000 字节 `0xFF` 内容不符，被新校验拒绝。已改为实际内容哈希，保留原业务断言；生产校验未放宽。首轮结果保存在 `/tmp/vane-library-correctness-results.json`，不计入最终通过。

## 验证结果

最终 fmt、完整 Clippy 和工作区测试通过：585 项通过、369 项默认忽略，11 组 doc-tests 完成。物化单测 15 项通过、1 项容量测量默认忽略，计入工作区不重复累加。

新空白隔离库 `vane_library_correctness_sync_final_01a2591b` 同步 66/66 通过；`vane_library_correctness_admin_final_01a2591b` 请求 43/43、受管文件 2/2、预热 18/18、恢复 7/7 通过。专用 PostgreSQL 18 容器 `vane-redesign58-01a25647`，回环端口 32769，夹具角色 `vane_fixture`；两库迁移成功数均为 33。所有过滤套件均核对非零通过数。

前端 typecheck、lint、build 和 29 项离线浏览器回归通过，提交配套 `web/dist`。文档 1094 条本地链接、185 个章节锚点及 `git diff --check` 通过。

最终命令、退出码和逐项日志见 `/tmp/vane-library-correctness-final-results.json` 与 `*-final.log`，浏览器日志为 `/tmp/vane-library-correctness-web-test.log`。本轮构建使用 `CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`。

本批不新增迁移，沿用 0001–0033。第 6 项固定请求运行准入、完成和恢复资格继续按独立子批迁入，第 7–8 项尚未实施。
