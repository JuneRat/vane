# Vane

自托管 NAS 网盘媒体入库与 302 直链播放系统。将网盘视频生成受管 `.strm`、同步所选元数据，经 Emby/Jellyfin 鉴权后单跳跳转到网盘直链；转码请求透明回源媒体服务器。Vane 不实现视频流中转、转码、TMDB 刮削、挂载或 Plex 支持。

**当前源码为 `0.5.0-dev`，尚未发布。** 最近记录的公开版本为 [v0.4.0-rc.8](docs/history/releases/release-0.4.0-rc.8.md)。两者的数据库不兼容，请勿将开发版直接连接到 0.4 数据库。

## 从哪里开始

- **使用已发布版本**　按 [0.4 镜像安装指南](docs/deploy-images.md)或[飞牛 NAS 指南](docs/deploy-fnos.md)部署。已有实例先看 [0.4 升级说明](docs/upgrade-0.4.md)。
- **试用开发版**　参照 [Compose](docker-compose.yml) 和[环境变量示例](.env.example)，准备独立的 PostgreSQL 18 空库、持久化数据目录和密钥。先阅读[数据库与备份要求](docs/database.md)，保留旧实例及其配套备份。
- **了解进度**　查看[项目状态](docs/status.md)、[现行架构](docs/architecture.md)和[文档导航](docs/README.md)。

## 开发版使用流程

1. 在「网盘账号 → 驱动配置」填写已获批的 115 App ID，扫码授权账号。配置任务根目录，并让媒体服务器能读取 Vane 的本地产物目录。
2. 在「媒体与播放」添加 Emby 或 Jellyfin。在「同步任务」新建任务并绑定媒体服务器，先选小目录手动入库，检查生成的 STRM、附属文件和媒体库发现结果。
3. 用真实客户端验证 Direct Play 和转码回源。使用多个 proxy 时，分别核对[节点授权](docs/proxy-grants.md)。
4. 按需配置[收件箱整理](docs/inbox-organizer.md)，先预演规则和目标路径。[AI 命名](docs/organizer-ai-naming.md)可选，保存配置不会自动调用模型。

手动完整扫描只新增或更新。Open115 的缺失判定仍待权限对照，实际自动删除保持关闭。详见[目录核对与清理边界](docs/library-reconciliation.md)。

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

默认 Rust 测试不连接数据库。真实数据库用例仅对一次性 PostgreSQL 18 设置 `VANE_TEST_DATABASE_URL` 后执行 `cargo test --workspace -- --ignored`；恢复演练另需 `VANE_TEST_BACKUP_IMAGE` 指向本次构建镜像。未设置这些变量时部分用例会跳过，不能把跳过算成实测通过。当前基线的具名验证见[架构迁移记录](docs/validation/current-architecture-migration-2026-12-12.md)。
