# Vane

自托管 NAS 网盘媒体入库与 302 直链播放系统。将网盘视频生成受管 `.strm`、同步所选元数据，经 Emby/Jellyfin 鉴权后单跳跳转到网盘直链；转码请求透明回源媒体服务器。Vane 不实现视频流中转、转码、TMDB 刮削、挂载或 Plex 支持。

当前开发版本：`0.4.0-dev`。`v0.3.0` 为已封板里程碑；开发线的升级限制和验证范围见下方文档。

当前优先级与实际完成情况见 [0.4 任务核对](docs/roadmap-0.4.md)，事件告警和监控配置见 [115 运维闭环](docs/operations-p0.md)。
实现状态、待验收项、工程落差与后续范围的汇总见 [项目现状报告](project_status_analysis.md)。
Intel NAS 镜像的构建来源、升级/恢复结果与真机待测范围见 [0.4 候选验收](docs/acceptance-0.4-candidate.md)。

## 部署与使用

- 预构建双架构镜像与免源码安装包：[镜像部署指南](docs/deploy-images.md)。GHCR 发布规则、digest 固定、首次安装与升级均在此说明；实际发布结果见候选验收记录。
- 飞牛 Intel NAS + Emby 同机部署：[部署指南](docs/deploy-fnos.md)。内部 19798 仅在容器网络使用。
- 通用 Docker Compose：[配置示例](.env.example) 与 [升级/部署注意事项](docs/upgrade-0.4.md)。需 PostgreSQL 18、持久化密钥及与媒体服务器共享的媒体目录。115 已获批 App ID 可在 Web「全局设置」中填写后再扫码添加账号。根 Compose 默认将 resolver 发布到宿主回环；远端媒体服务器须显式配置私网地址。
- 管理与运维：[NAS CLI](docs/admin-cli.md)、[同步策略与客户端边界](docs/operations-p1.md)、[运行保留与播放观测](docs/operations-p2.md)、[备份恢复](docs/database.md#6-部署与备份恢复运维基线)。

首次使用先完成账号授权、任务根目录和媒体实例绑定，再手动选择小目录验证入库、播放和冲突保护。默认不自动进行全量清库扫描。真机客户端兼容状态以[验证矩阵](docs/operations-p1.md#客户端兼容矩阵与验证边界)为准。

## 开发与验证

依赖边界与规则见 [AGENTS.md](AGENTS.md)，协议及业务契约见 [架构](docs/architecture.md) 和 [数据库](docs/database.md)。Rust 工具链由 `rust-toolchain.toml` 固定；前端 CI 使用 Node 24。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web ci --ignore-scripts
npm --prefix web run typecheck
npm --prefix web run lint
npm --prefix web run build
npm --prefix web test
python3 -m unittest discover -s deploy/tests -p 'test_*.py'
```

默认 Rust 测试不连接数据库。真实数据库用例仅对一次性 PostgreSQL 18 设置 `VANE_TEST_DATABASE_URL` 后执行 `cargo test --workspace -- --ignored`；恢复演练另需 `VANE_TEST_BACKUP_IMAGE` 指向本次构建镜像。未设置这些变量时部分用例会跳过，不能把跳过算成实测通过。记录见 [0.4 加固验证](docs/validation-0.4.md)。
