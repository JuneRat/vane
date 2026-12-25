# Vane

Vane 是自托管的 NAS 网盘媒体入库与直链播放系统。它为 115 网盘视频生成受管 `.strm`，按需下载字幕、NFO 和图片。Emby 或 Jellyfin 用户通过权限校验后，直放单跳 302 到网盘，转码请求回到媒体服务器。

## 使用前提

- 当前支持 **115 网盘**，需自备一个已在 [115 开放平台](https://open.115.com/) 获批的 **App ID**（在首次添加网盘账号时填入即可）。
- 媒体服务器支持 **Emby** 与 **Jellyfin**，需与 Vane 挂载同一份本地 STRM 输出目录（建议媒体服务器以只读方式挂载）。

## NAS 快速安装

使用[当前版本](docs/status.md)时请新建独立项目，使用空库和空媒体目录。旧单容器和 0.4 库无法直接升级。

1. 从 [GitHub Releases](https://github.com/JuneRat/vane/releases) 下载 `compose.yaml`，或直接使用仓库中的[默认 Compose](deploy/nas/compose.yaml)（默认拉取 `ghcr.io/junerat/vane:v0.6.0` 双架构镜像；从源码自构建 `docker build -t vane:nas-local .` 时在 `.env` 设置 `VANE_IMAGE=vane:nas-local` 即可）。默认自带 PostgreSQL 18、仅需映射 `10032`（Web 管理 + 局域网 STRM 解析）和 `10033`（播放代理）两个端口，**零必填环境变量**。复用现有 PostgreSQL 15+ 实例见[外部数据库](docs/deployment.md#使用已有-postgresql)。
2. 按需在 `compose.yaml` 或 `.env` 中调整 `PUID`/`PGID`（默认 `1000`）后运行 `docker compose up -d`。
3. 查看首次启动日志 `docker compose logs vane` 获取首次登录凭据，访问 `http://NAS_IP:10032` 设置管理密码。发布版 v0.6.0 使用初始化码，源码构建版使用[临时密码](docs/deployment.md#首次登录与密码恢复)。按[使用指南](docs/guide.md)连接网盘和媒体服务器，从小目录验证首播。

手动完整扫描只新增或更新。115 缺失判定尚未通过权限对照，实际自动删除关闭。

[部署与备份](docs/deployment.md) · [功能契约](docs/features.md) · [项目状态](docs/status.md) · [文档导航](docs/README.md)

## 开发

先读 [AGENTS.md](AGENTS.md) 和[架构](docs/architecture.md)。Rust 工具链由 `rust-toolchain.toml` 固定。前端使用 Node 24，见[前端开发与贯通回归](web/README.md)。部署脚本测试运行 `python3 -m unittest discover -s deploy/tests -p 'test_*.py'`。

仅在专用 PostgreSQL 15+（推荐 18）上设置 `VANE_TEST_DATABASE_URL` 后执行 `cargo test --workspace -- --ignored`。镜像恢复演练还需 `VANE_TEST_BACKUP_IMAGE`。具名结果见[验证索引](docs/validation/README.md)。
