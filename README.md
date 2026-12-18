# Vane

自托管 NAS 网盘媒体入库与 302 直链播放系统。将网盘视频生成受管 `.strm`、同步所选元数据，经 Emby/Jellyfin 鉴权后单跳跳转到网盘直链；转码请求透明回源媒体服务器。Vane 不实现视频流中转、转码、TMDB 刮削、挂载或 Plex 支持。

**`0.5.0-beta.4` 已发布 [GHCR 双架构候选镜像 `511237a`](docs/validation/nas-postgres.md#nas-候选-511237a)，尚未打版本标签。** 默认只启动 Vane 和 PostgreSQL 18 两个容器。Vane 启动时自动迁移数据库。上次发布的 [Beta 3 候选镜像](docs/validation/nas-single-image.md#beta-3-ghcr-候选发布与升级复验) 使用旧部署方式。请为新版创建独立项目和空库，不直接沿用旧项目或数据卷。

## NAS 快速安装

1. 在 NAS 空项目中选用[默认 Compose](deploy/nas/beta4/compose.yaml) 或[已有 PostgreSQL 模板](deploy/nas/beta4/compose.external.yaml)，将选中的文件命名为 `compose.yaml`。外部库先按[接入说明](docs/nas-install.md#使用已有-postgresql)配置。
2. 在 Compose 项目环境变量中设置 `VANE_SETUP_CODE`，使用至少 16 位随机字母数字。确认 19797、19798、19799 空闲后启动项目，命令行可在项目目录运行 `docker compose up -d`。
3. 等服务健康后访问 `http://NAS_IP:19799`，输入初始化码并设置管理密码。按首页提示确认 NAS 地址，让 Jellyfin 或 Emby 也能读取项目的 `media` 目录。

## 从哪里开始

第一次部署或接手现有实例时，先读[管理员手册](docs/administrator.md)。它按当前源码的控制台入口串起安装、授权、同步目录、媒体服务器、首播和故障定位。

- **NAS 全新安装**　按[NAS 安装指南](docs/nas-install.md)使用单文件 Compose，连接已有 Jellyfin 或 Emby。
- **维护**　查看[独立数据库备份与恢复](docs/nas-maintenance.md)。
- **其他环境**　参照[通用部署](docs/prototype-delivery.md)准备独立的 PostgreSQL 18 空库和数据目录。
- **了解进度**　查看[项目状态](docs/status.md)、[现行架构](docs/architecture.md)和[文档导航](docs/README.md)。

## 当前源码使用流程

1. 在「连接管理 → 驱动配置」填写已获批的 115 App ID，再从「连接管理 → 网盘账号」扫码授权账号。
2. 在「连接管理 → 媒体服务器」添加 Emby 或 Jellyfin，测试连接并确认媒体服务器能读取 Vane 的本地产物目录。
3. 在「同步目录 → 新建同步目录」选择网盘来源、本地输出和媒体服务器绑定，先扫描小目录，检查托管文件、STRM 和媒体服务器收录结果。
4. 在「播放与诊断 → 链路自检」确认地址、权限和绑定，再用真实客户端验证 Direct Play 和转码回源。使用多个 proxy 时，分别核对[节点授权](docs/proxy-grants.md)。
5. 按需配置[整理归档](docs/inbox-organizer.md)，先预演规则和目标路径。[AI 命名](docs/organizer-ai-naming.md)可选，保存配置不会自动调用模型。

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
