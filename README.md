# Vane

Vane 是自托管的 NAS 网盘媒体入库与直链播放系统。它为 115 网盘视频生成受管 `.strm`，按需下载字幕、NFO 和图片。Emby 或 Jellyfin 用户通过权限校验后，直放单跳 302 到网盘，转码请求回到媒体服务器。

## NAS 快速安装

使用[当前候选版](docs/status.md)时请新建独立项目，使用空库和空媒体目录。旧单容器和 0.4 库无法直接升级。

1. 下载[默认 Compose](deploy/nas/beta4/compose.yaml)，在新项目中保存为 `compose.yaml`。默认启动独立 PostgreSQL 18 和 Vane。复用现有 PostgreSQL 15+ 实例见[外部数据库](docs/deployment.md#使用已有-postgresql)。
2. 设置项目环境变量 `VANE_SETUP_CODE`，使用至少 16 位随机字母数字。在可信局域网内确认 19797、19798、19799 空闲后运行 `docker compose up -d`。
3. 服务健康后访问 `http://NAS_IP:19799`，输入初始化码并设置管理密码。按[使用指南](docs/guide.md)连接网盘和媒体服务器，从小目录验证首播。

手动完整扫描只新增或更新。115 缺失判定尚未通过权限对照，实际自动删除关闭。

[部署与备份](docs/deployment.md) · [功能契约](docs/features.md) · [项目状态](docs/status.md) · [文档导航](docs/README.md)

## 开发

先读 [AGENTS.md](AGENTS.md) 和[架构](docs/architecture.md)。Rust 工具链由 `rust-toolchain.toml` 固定。前端使用 Node 24，见[前端开发与贯通回归](web/README.md)。部署脚本测试运行 `python3 -m unittest discover -s deploy/tests -p 'test_*.py'`。

仅在专用 PostgreSQL 15+（推荐 18）上设置 `VANE_TEST_DATABASE_URL` 后执行 `cargo test --workspace -- --ignored`。镜像恢复演练还需 `VANE_TEST_BACKUP_IMAGE`。具名结果见[验证索引](docs/validation/README.md)。
