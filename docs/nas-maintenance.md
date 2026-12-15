# 单镜像升级与恢复

适用于已设管理密码、使用默认文件密钥和标准三处挂载的 [NAS 项目](nas-install.md)。准备 Python 3.9+、Docker Compose 和部署包内的 [nas_backup.py](../deploy/nas_backup.py)。把脚本放在项目目录，使用能管理本机 Docker 的账号。独立数据库走[成套备份](paired-backup.md)。

在「系统设置 → 运维工具 → 运维与备份参考」选择停服备份、版本升级或隔离恢复，停服前下载离线步骤。升级时手动输入发布说明中的目标版本，页面按正式版、rc 和 beta 序号在本地比较。恢复保护中、版本未知或目标不高于当前版本时不提供升级步骤。页面不会联网检查发布版本或操作 Docker。

## 停服备份

确认当前项目名和配置文件正确，停掉所有目录写入者，留足两个副本的空间。先保存原 Compose、环境配置和旧镜像。快照含主密钥、密码哈希、数据库和整个媒体挂载，不包含网盘源文件。只存放在挂载之外的私有目录，另行加密保管。下列命令逐条执行，任一步失败就停止。使用全新输出目录。

```sh
cid=$(docker compose ps -q vane)
image=$(docker inspect --format '{{.Image}}' "$cid")
docker compose stop vane
python3 nas_backup.py create "$cid" ./vane-snapshot
python3 nas_backup.py verify ./vane-snapshot "$image"
```

工具要求原容器已退出、PostgreSQL 18 正常关闭。仅以只读挂载读取数据，拒绝链接和特殊文件。生成 snapshot.tar 和 manifest.json，SHA-256 可识别损坏，不能证明文件来源。只恢复自己保管的可信快照。若只做备份，校验后用 `docker compose start vane` 启动原项目。

## 升级

核对发布说明和目标版本，确认支持当前数据库版本。只替换原 Compose 中的镜像摘要，保持项目名、环境和全部挂载。执行 `docker compose config --quiet`、`docker compose pull vane`、`docker compose up -d --wait vane`。检查健康状态、版本、登录和目录。迁移失败时停服并保留日志和原卷，不可将旧镜像直接接到已迁移的卷。不要执行 `down -v`。

## 新卷隔离恢复

在同架构主机上保留备份时的原镜像。新终端请将 image 变量设为备份时记录的本地镜像 ID，勿替换成多架构清单摘要。脚本先核对镜像 ID、校验和和必要文件，再新建三个 Docker 卷，使用独立 UUID 执行 [prepare-recovery](recovery-admission.md)。新卷的 Movies 和 TV 顶层目录若无法写入，将仅修正这两个目录的属主和用户权限。失败保留现场，按 restore-id 和 volumes.json 查找本次副本，重试使用新目录。

```sh
python3 nas_backup.py restore ./vane-snapshot "$image" ./vane-restored
```

在新目录单独配置初始化码，清除外部项目名覆盖，进入该目录运行 `docker compose up -d --pull never --wait`。默认无网络、无发布端口。用 `docker compose ps` 检查健康。演练完成运行 `docker compose stop`，保留外部卷。

正式切换前保持原项目停机，核对新项目名、卷和媒体服务器挂载。新副本的媒体文件位于独立命名卷。移除隔离配置后先只向可信管理端开放 19799，使用原管理密码登录，核验恢复状态。按[恢复顺序](recovery-admission.md#恢复顺序)核对真实文件与旧任务后才决定是否开放写入、恢复网络和播放端口。旧快照无法撤销网盘上的实际操作。
