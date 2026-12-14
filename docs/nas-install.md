# Vane 0.5 飞牛 NAS 全新安装

适用于 Intel / AMD 64 位 Linux NAS、Docker Compose v2 及以上、已有桥接网络的 Emby 容器。安装包只启动 Vane、一次性建库服务和 PostgreSQL 18。旧实例的配置、账号、密钥、数据库和媒体文件不导入。

## 初始化一次

选择空的专用目录，解压后进入 `deploy/fnos`。确认局域网地址固定，8097 和 19799 空闲，管理端口只允许可信设备访问。不要设置外部 `COMPOSE_PROJECT_NAME` 或用 `-p` 覆盖项目名。将示例 IP 换成 NAS 的私有 IPv4 地址。

```sh
sudo sh init.sh 192.168.1.10
sudo docker compose config --quiet
```

脚本生成独立的项目名、数据库双账号口令和管理令牌，保存在权限 0600 的 `.env`。另建 UID 10001 可写的 `media/Movies` 和 `media/TV`。遇到已有 `.env` 或 `media` 会停止。保留脚本输出的网络名。不要把完整配置或令牌发到聊天和日志里。

## 启动

按交付形式选择一行，在同一目录执行。

| 交付形式 | 命令 |
| --- | --- |
| 本地镜像包，根目录有 images.tar | `sudo docker load -i ../../images.tar && sudo docker compose up -d --no-build --pull never` |
| 仓库发布的镜像包 | `sudo docker compose pull && sudo docker compose up -d --no-build` |
| 完整源码 | `sudo docker compose up -d --build` |

用 `sudo docker compose ps -a` 检查。首次启动会创建项目专属的 pgdata 和 vane-data 卷。postgres 健康后，migrate 在空库创建当前表结构和受限账号，退出码应为 0，随后 vane 启动。用 `sudo docker compose exec vane vane healthcheck` 检查服务。失败时先检查端口、磁盘和目录权限，保留现场。

## 接入现有 Emby

1. 在 Emby 自己的 Compose 中保留原有网络和挂载，追加下面的网络及只读挂载。替换示例路径和网络名，网络名也可以用 `sudo grep '^COMPOSE_PROJECT_NAME=' .env` 查到项目名后追加 `_edge`。按原有部署方式应用 Emby 配置。仅加入 edge 网络，数据库和解析端口无需映射到宿主机。

```yaml
services:
  emby:
    volumes:
      - /实际安装路径/deploy/fnos/media:/media/vane:ro
    networks:
      - default
      - vane_edge
networks:
  vane_edge:
    external: true
    name: vane-示例项目编号_edge
```

2. 将 `/media/vane/Movies` 或 `/media/vane/TV` 加入对应 Emby 媒体库。Emby 必须能解析 STRM 里的 `http://vane:19798`。若 Emby 使用 host 网络，先单独规划解析地址与访问控制，以上桥接配置不适用。
3. 在可信局域网访问 `http://NAS_IP:19799`，使用本机 .env 内的 VANE_ADMIN_TOKEN 登录。在「网盘账号 → 驱动配置」填写 115 App ID，扫码添加账号。在「媒体与播放」添加上游，如 `http://emby:8096`，测试连接并读取媒体库。
4. 选一个小目录创建同步任务，输出到 `/media/Movies`，路径映射为 Vane 的 `/media` 对应 Emby 的 `/media/vane`。先手动入库，核对文件和媒体库发现，再从客户端经 `http://NAS_IP:8097` 检查直放和转码回源。初期保持整理写入和自动清理关闭。

日常重启用 `sudo docker compose restart`，无需重新初始化。保管好 .env、两个命名卷与 media 目录。停用时先停止 Vane，注意 Emby 依赖共享网络。不要使用 `down -v`，它会删除数据库和密钥卷。
