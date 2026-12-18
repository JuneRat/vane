# 当前多 proxy 覆盖与双进程重启

日期：2026-12-12。关联[节点授权契约](../features.md#播放与隔离)、[R2 原验证](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/status-2026-12-12.md#r2-验证2026-12-07)、[产品隔离目标](../roadmap.md#已确认的需求)。本批只修改测试和文档，不修改真实节点凭据、授权或媒体绑定。

## 已有证据的适用性

从 R2 `c56dcba` 到本轮基线，节点实体、授权持久化及 scope/generation 栅栏没有行为改动；sidecar 与路由的改动是媒体类型归属迁入，用户权限响应已迁入 media 并增加精确条目身份核验。因此复用 R2 的节点矩阵、显式共享、伪造节点头、无实例请求、热缓存、解绑、在途撤销、轮换和 core 故障证据，并对当前源码执行对应 HTTP 回归；没有重复整套 R2 数据库矩阵。

原 `pg_restore_snapshot` 的隔离 dump/restore、90 秒旧快照健康失效和单 proxy 进程重启证据继续保留原版本范围。本轮未重跑其全量数据恢复，不扩大为 NAS 实际多节点客户端或完整真实部署恢复验收。

## 本轮补充

在 `two_proxy_grants_isolate_playback_share_explicitly_and_fence_revocation` 的现有矩阵末尾，补充两个独立 `vane proxy` 子进程。每个使用独立 NodeId、凭据、播放和健康端口，配置为空且清空继承环境，只连接本批 core HTTP 和媒体 Mock。

| 阶段 | 核验 |
| --- | --- |
| 当前 HTTP 矩阵 | 各节点仅见自己的实例/任务；用户拒绝不取链；跨节点取链拒绝；显式共享后可访问；移除 scope、解绑、在途撤销及旧凭据均阻止新取链 |
| 两进程初启 | 使用已经轮换/收窄后的持久凭据与范围，健康就绪；各自内容 302、另一节点的 host 404 |
| 重启接续 | 关闭两 proxy 进程和 core HTTP，core 不可用时受控失败；从当前绑定重建 core HTTP 状态，再启动两 proxy 二进制，重新获取当前授权后各自 302、跨节点 404 |
| 缓存与保护 | 保留 core resolver 的已热 CDN 缓存，重启后仍按当前范围校验；节点 enabled/generation 保持，不由重启重建或扩大授权 |

这里是 core HTTP 状态重建和独立 proxy 进程重启，resolver 保留以核验热缓存；不写成整个 core 操作系统进程或真实数据库恢复。外部媒体/CDN 均为 Mock，302 只验证取链，不访问 CDN 或声称客户端解码成功。子进程通过守卫在正常/失败退出时清理，本批 PostgreSQL 容器及临时数据库独立创建并清理。

## 验证结果

最终 fmt、workspace/all-targets Clippy（`-D warnings`）和完整工作区测试均退出 0；工作区 711 项通过、468 项默认忽略，11 组 doc-tests 完成。显式隔离专项如下：

| 检查 | 结果 |
| --- | --- |
| `pg_server two_proxy_grants_isolate_playback_share_explicitly_and_fence_revocation` | 实际 1 项通过，0 忽略；包含两 proxy 二进制各两次启动及重启后的路由/授权/缓存断言 |
| `pg_admin proxy_grant_api_requires_admin_hides_credentials_and_serializes_updates` | 实际 1 项通过，0 忽略 |

专项使用 `cargo test -p vane-server --test <SUITE> --locked --offline <FILTER> -- --ignored --test-threads=1 --nocapture`，新建专用 PostgreSQL 容器及独立数据库，最终脚本退出 0 并清理本批容器。Rust/Cargo 输入 SHA256 为 `beb3c666f59159aedff8020d57a405197ff5759d54f93114cbc496b753a672b3`，与完整门禁及同期整理专项一致；本轮专项共 10 项（整理 8、节点 2），无交集。

首轮补充阶段的所有路由断言通过，但测试错误地按历史调用数推算多一次 CDN 取链，实际已热缓存使总数为 4。改为在首次两进程验证后保存实际调用基线，再核验重启不额外取链；没有修改生产缓存或授权规则，初轮失败保留并不计通过。

日志、命令、实际测试数和源码输入指纹保存在 gitignored `target/business-closeout-20261212/`。本批没有部署或替换真实镜像，真实节点授权及原媒体绑定保持。NAS 客户端、多节点真实部署恢复和目标容量仍未验收。
