# NAS 备份与恢复

适用于 [NAS 独立数据库模板](nas-install.md)。先用 `docker compose config --services` 确认模板。以下步骤针对合并启动的源码模板。旧候选若列出 `migrate`，升级时仍须同时更新两个服务的镜像摘要并执行 `docker compose pull vane migrate`，隔离恢复将下文的 `vane nas-migrate` 改为 `migrate`。使用默认文件密钥，准备 Python 3.9+、Docker Compose 和部署包中的 `deploy/backup.py`、`deploy/backup_data.py`。在「系统设置」中的运维与备份区域可比较版本、下载离线步骤。Web 不操作 Docker。旧单容器快照不能导入本模板。

## 停服备份

在项目目录确认当前项目名和配置，保留原 Compose、环境、应用镜像及数据库版本。停止其他写入者。保持 PostgreSQL 在线，停止应用，单独为媒体目录创建一致快照。备份目录须在挂载之外并限制访问。下列命令逐条执行，失败立即停止，每次使用全新快照目录。

```sh
umask 077
image=$(docker compose images -q vane)
docker compose stop vane
mkdir ./vane-data-snapshot
docker compose cp vane:/data/. ./vane-data-snapshot
```

默认部署使用独立的 postgres 服务。外部库在下列 `create` 后加 `--external`，工具通过模板里的临时 pgtools 客户端连接原库，使用同一导出快照读取清单并执行 pg_dump。两种模式都用临时 PostgreSQL 18 演练。

```sh
bundle=$(python3 deploy/backup.py create ./backups --data-snapshot ./vane-data-snapshot --key-mode file)
python3 deploy/backup.py drill "$bundle" --image "$image"
```

私密保存 [format 3 备份](paired-backup.md)、媒体快照及镜像 ID。备份含主密钥和已有的管理密码哈希，不包含网盘源文件。首次成功启动后即可演练空库备份。出现 `master key check failed` 时停止恢复，核对数据库、数据卷和密钥来源，勿删除密钥或校验记录。仅备份时可用 `docker compose start vane` 重启原项目。

## 升级

仅限发布说明明确支持的版本。完成备份和演练后，将 `vane` 改为目标镜像摘要，保留项目名、环境、卷和 PostgreSQL 版本。执行 `docker compose config --quiet`、`docker compose pull vane`、`docker compose up -d --wait vane`。核对版本、登录、媒体目录。失败时保留现场，不要让旧应用连接已迁移的库。

## 隔离恢复

停服前可在本地源码版「系统设置 → 运维与备份参考 → 隔离恢复」下载离线步骤。默认库和外部库的还原命令只执行对应的一条。

使用可信的配套备份和原版本镜像，先运行上述 drill。实际恢复须新建独立项目、网络、空库和卷。保持原实例和新项目业务停服，核对数据库目标，尤其不能让外部模板指向原库。还原媒体副本和数据卷内容，保留文件权限和相对路径，确保 UID 10001 能访问。不要将原库、原媒体挂载或原数据卷交给恢复副本。

默认部署只启动新项目的 postgres，待其健康后执行下列还原命令。外部模式跳过启动数据库，第一行改用 `docker compose run --rm --no-deps -T pgtools pg_restore --single-transaction --no-owner --no-acl < "$bundle/vane.dump"`。所有命令均在新项目目录执行。

按[恢复顺序](recovery-admission.md#恢复顺序)为本次还原预先生成并保存一个全新的非零 UUID，将其赋给当前终端的 `RESTORE_ID`。即使备份中已有恢复保护，也需要新 ID。若最后一步回执丢失，只用同一个 ID 重试最后一步。

```sh
docker compose exec -T postgres pg_restore --single-transaction --no-owner --no-acl -U vane -d vane < "$bundle/vane.dump"
docker compose run --rm --no-deps vane nas-migrate
docker compose run --rm --no-deps vane verify-restore
docker compose run --rm --no-deps vane prepare-recovery --restore-id "${RESTORE_ID:?请先设置并保存本次还原的 UUID}"
```

核对返回的恢复代次与保存的 UUID 一致，确认保护已启用后再启动隔离副本，核验原密码、绑定及真实文件。按[恢复顺序](recovery-admission.md#恢复顺序)决定何时重新开放写入。数据库回退无法撤销网盘操作。
