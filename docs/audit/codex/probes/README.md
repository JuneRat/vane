# Codex L3 离线探针

2026-12-05，针对 `1149771a746b60ab91fdc4ec07685adafc40a3b8` 加当日工作树，调用项目的真实生产 API 来观察审计问题。全部合成凭据，HTTP 仅监听本机回环地址，没有生产数据库或真实网盘请求。

**这些是缺陷观察探针，断言的是修复前的行为。通过不代表修复完成；未来修复后应将其改成验证目标不变量的正常回归测试。**

## 运行

从仓库根目录执行：

```sh
CARGO_TARGET_DIR=target cargo test --locked --offline --manifest-path docs/audit/codex/probes/Cargo.toml -- --nocapture
cargo fmt --manifest-path docs/audit/codex/probes/Cargo.toml -- --check
CARGO_TARGET_DIR=target cargo clippy --locked --offline --manifest-path docs/audit/codex/probes/Cargo.toml --all-targets -- -D warnings
```

目录内独立 `[workspace]` 不改变主项目成员；路径依赖实际项目 crates。Cargo.lock 从项目已有锁文件派生，保持现有依赖版本，加入探针根包；不在审计中更新依赖。离线运行需要本机已缓存这些依赖，HTTP 探针需要本机监听权限。构建产物写入根目录已有的忽略目录 target。

最终结果：[测试原始输出](results.txt) 为 **6 passed / 0 failed**，fmt exit 0，严格 Clippy exit 0，见 [Clippy 输出](clippy.txt)。首次普通沙箱下 HTTP 绑定被拒绝，放行本地监听后重跑成功；该失败不属于业务失败。详见 [L3 报告](../03-impl.md)。

## 探针与证据边界

| 探针后缀（均带 `observed_` 前缀） | 观察事实 | 范围 |
| --- | --- | --- |
| bootstrap_drops_revision_and_accepts_rollback | wire 100 被装为 0；随后接受 80 并改变策略 | 实际 SnapshotSync/ProxyState + Mock HTTP |
| rejected_revision_commits_etag_and_health | 已应用 100 拒绝 80，下一请求 ETag 却为 80，200/304 均刷新健康 | 实际同步/健康实现；无数据库恢复操作 |
| core_forwards_claimed_scope_with_no_active_servers | 当前无实例仍将调用方任务集合传给 resolver，返回 200 | 实际 CoreSidecar router；resolver 是记录器，非完整越权攻击 |
| valid_snapshot_exceeds_transport_limit | 40×1000 配置通过领域校验，真实编码为 2,491,619 bytes | 真实类型/序列化；未创建 DB 实体或实际发送大响应 |
| cancelled_persist_loses_refreshed_credentials | 刷新成功后 CAS 阻塞，实际 registry drain 中止；再次 load 第二次刷新，DB mock 版本仍为 1 | 实际编排器/registry，驱动/store/directory 为 Mock；不验证真实错误码 |
| registry_accepts_work_after_drain | drain 返回后 spawn 仍执行 | 真实 registry；未注入完整 scheduler 停机交错 |

Token 探针用 Notify 同步到 store 入口再 drain，无概率性 sleep；测试的短 timeout 只避免挂死。存储 Mock 仅需表达“写尚未成功”，没有模拟 PostgreSQL 的所有锁/CAS 情形。

SHA1 搜索完整性、审批 DB 故障分类与 PATCH 并发覆盖目前为源码确认项，不包含在 6 个动态探针内。详细符号锚点、触发条件和建议位于报告。
