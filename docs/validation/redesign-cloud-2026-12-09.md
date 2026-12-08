# 共享 cloud 本地验证证据（2026-12-09）

范围：接续路线第 5 项，共享账号身份、凭据刷新、配额、冷却及其实际调用链。起点为 `76d257b2272ee8231c546d6927ebaee5715068f5`，开始时工作区干净。实现与本记录在同一原子提交中保存；当前状态以[项目状态](../status.md)为准，契约见[共享 cloud](../cloud-access.md)。没有推送、部署、真实实例切换或真实网盘请求。

## 环境与命令

使用本轮创建的 `vane-redesign58-01a25647` PostgreSQL 18 Alpine 容器，端口仅绑定 127.0.0.1，数据库与角色均为专用 `vane_fixture`。未使用已有 Vane、NAS 或其他项目的数据库/容器。HTTP 上游使用 wiremock 或进程内 Mock；凭据、文件和根目录均为夹具。

Cargo 构建以 `CARGO_BUILD_JOBS=2` 串行执行，PostgreSQL 回归以 `--test-threads=1` 执行；用例自身的并发、取消和故障窗口保留。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# VANE_TEST_DATABASE_URL 指向上述专用容器
cargo test -p vane-server --test pg_server -- --ignored --test-threads=1
cargo test -p vane-server --test pg_admin -- --ignored --test-threads=1
python3 -m unittest discover -s deploy/tests -p 'test_*.py'
```

## 已完成结果

| 检查 | 结果 |
| --- | --- |
| fmt / Clippy / diff | 通过，未跳过门禁 |
| 完整工作区 | 532 项通过、351 项数据库/环境用例默认忽略；11 组 doc-tests 完成 |
| 隔离库 pg_server | 6 项全部通过 |
| 隔离库 pg_admin | 221 项全部通过 |
| 隔离库 sync_pg | 59 项全部通过，涵盖检查点并发、事件代次、受管文件及取消恢复 |
| 可选 organizer-probe Clippy | 全部通过 |
| 部署 Python | 54 项执行，53 项通过、1 项镜像环境用例跳过 |
| 文档链接与锚点 | 79 份文档的 1040 个本地链接、171 个章节锚点通过 |

## 故障与安全证据

新增 Token 用例核对配额等待期间停用账号零发送、等待期间凭据轮换采用持久赢家且不重复刷新、不同 cloud 服务共享后台冷却而播放通道独立、恢复保护保留 pending 日志和原版本并明确拒绝重放，以及上游/存储错误不能在展示中输出秘密。新增身份用例核对大整数字符串、精确比较和非法还原；原刷新 CAS、取消和加密日志用例继续执行。

`pg_server` 实际验证并发刷新只执行一次、显式释放刷新会话、数据库写超时后的加密日志重启恢复，以及当前媒体/节点授权对陈旧缓存和在途请求的约束。成功后的 Token 版本、持久密文与恢复日志状态均有断言。

中间编译和 Clippy 错误均已修正，最终完整工作区重验通过。一次工作区测试在编译阶段主动停止以完成凭据错误脱敏，不计为通过证据；表中工作区数字来自最终完整执行。没有通过放宽超时、删减核心断言或跳过 hooks 获取通过结果。

## 适用边界

本批没有新增迁移或删除已有记录；沿用账号、冷却、身份和加密日志格式。前端源码和构建产物未变，本批不将历史浏览器结果重复计为新证据。可选整理诊断功能、管理集成及文档检查已通过。

本记录交付第 5 项基础职责迁入。账号旧限额快照与并发热更新、冷却观察与新内存事件、half-open 探针取消和迟到响应的窗口仍需独立证明并处理；第 5 项尚未整体完成。后续第 6–8 项仍属同一个持续 goal。完整 R3、Missing 协议、消失目录处置、实际自动 unlink、性能/NAS/容量/长稳仍未验收；430004 与成功空 data 继续 Unknown。未知远端写入、恢复后的未决本地意向与无法核验的凭据日志继续保护，不自动重放或标记成功。
