# Vane

自托管 NAS 网盘媒体入库与 302 直链播放系统。将网盘视频生成受管 `.strm`、同步所选元数据，经 Emby/Jellyfin 鉴权后单跳跳转到网盘直链；转码请求透明回源媒体服务器。Vane 不实现视频流中转、转码、TMDB 刮削、挂载或 Plex 支持。

当前处于**原型架构重设计**阶段，允许重新划分模块、内部接口和数据模型。已确认目标为 16 GB 家用 NAS、10 万级媒体、约 5 人同时播放和多个 proxy 的内容隔离；R1 持久入库请求已有本地实现，其他批次继续推进；目标能力和本地增量不代表已发布能力。

- [文档导航](docs/README.md)：按开发、协议、部署和历史证据查找文档。
- [项目状态](docs/status.md)：已有交付、当前进度和待验证事项。
- [重设计方案与实施顺序](docs/prototype-architecture-redesign.md)：已确认需求、业务边界和 R0–R4 工作批次。

最近记录的发布基线为 `v0.4.0-rc.8`；该发布之后的本地增量与验证范围见项目状态。旧版本发布、升级和验收记录保留在[历史目录](docs/history/README.md)。

## 现有版本的部署与使用

- 预构建双架构镜像与免源码安装包：[镜像部署指南](docs/deploy-images.md)。GHCR 发布规则、digest 固定、首次安装与升级均在此说明；实际发布结果见候选验收记录。
- 飞牛 Intel NAS + Emby 同机部署：[部署指南](docs/deploy-fnos.md)。内部 19798 仅在容器网络使用。
- 通用 Docker Compose：[配置示例](.env.example) 与 [升级/部署注意事项](docs/upgrade-0.4.md)。需 PostgreSQL 18、持久化密钥及与媒体服务器共享的媒体目录。115 已获批 App ID 可在 Web「全局设置」中填写后再扫码添加账号。根 Compose 默认将 resolver 发布到宿主回环；远端媒体服务器须显式配置私网地址。
- 管理与运维：[NAS CLI](docs/admin-cli.md)、[同步策略与客户端边界](docs/operations-p1.md)、[运行保留与播放观测](docs/operations-p2.md)、[备份恢复](docs/reference/database-baseline.md#6-部署与备份恢复运维基线)。

现有版本首次使用先完成账号授权、任务根目录和媒体实例绑定，再手动选择小目录验证入库、播放和冲突保护。现有版本的完整扫描仍由管理员指定目录；新设计的周期核对与默认自动清理目标以重设计方案为准。真机客户端兼容状态以[验证矩阵](docs/operations-p1.md#客户端兼容矩阵与验证边界)为准。

## 开发与验证

开发规则见 [AGENTS.md](AGENTS.md)；修改前先区分[目标设计](docs/prototype-architecture-redesign.md)与[现有行为](docs/architecture.md)。Rust 工具链由 `rust-toolchain.toml` 固定；前端 CI 使用 Node 24。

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

默认 Rust 测试不连接数据库。真实数据库用例仅对一次性 PostgreSQL 18 设置 `VANE_TEST_DATABASE_URL` 后执行 `cargo test --workspace -- --ignored`；恢复演练另需 `VANE_TEST_BACKUP_IMAGE` 指向本次构建镜像。未设置这些变量时部分用例会跳过，不能把跳过算成实测通过。记录见 [0.4 加固验证](docs/history/validation/validation-0.4.md)。
