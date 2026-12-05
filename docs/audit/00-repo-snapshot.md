# L0 仓库共享快照 (Repo Snapshot)

- **生成时间**: 2026-12-05 15:15:03
- **Git 状态**: `main` @ `1149771`
- **识别技术栈（人工补正）**: Rust Edition 2024 / PostgreSQL 18 / React + TypeScript + Vite / Docker

## 审计基线与快照补正

- 日期为 2026-12-05，时区 Asia/Shanghai；完整 HEAD：`1149771a746b60ab91fdc4ec07685adafc40a3b8`，当前版本 `0.4.0-dev`。
- 审计对象是当前工作树，包含未提交的播放失败诊断、前端和文档改动，不能视为仅针对 HEAD。审计前已有改动见 [L1 报告](codex/01-macro.md)。
- 原 prepare 脚本已执行一次。脚本第 52/53 行的 `\vert{}\vert{}` 导致一级项目识别错误并遗漏 web；本次只在 `docs/audit/` 补正快照与扫描记录，没有修改技能脚本。
- 未发现 `.auditignore`。补充统计使用 `rg --files`，排除锁文件、依赖、构建产物、fixtures/mocks 与审计目录；不读取本地配置或密钥。
- 补充库存为 302 个文件：Rust 169、TS 11、TSX 42、SQL 17；并非逐文件深读。
- `src/` 下 Rust 文件与行数（含内联测试）：core 18 / 7426；drivers 10 / 3191；db 22 / 5276；proxy 13 / 3672；sync 17 / 9735；server 44 / 16988。
- 六 Crate 的 Cargo.toml 均已核对：core 无内部依赖；drivers/db/proxy 仅依赖 core；sync 依赖 core/drivers/db；server 依赖其余五个。生产依赖方向符合 AGENTS.md，server 的测试自引用用于 test-hooks。
- 补充 web 清单：React 19.2、TypeScript 5.9、Vite 7.2、Tailwind 4.3；提供 typecheck/lint/build/test 脚本。这里只描述清单声明，未核对锁定解析版本或外部漏洞库。
- 本机工具：Cargo 1.98.1、Node v26.9.0；仓库 CI 使用 Node 24。`cargo-audit`、`gitleaks`、`tokei`、`cloc` 不可用。
- CI 配置包含部署 Python 测试、前端检查与浏览器回归、Rust 门禁及 DAG、独立 PG 18 ignored 测试与镜像恢复。本次实际执行范围见 [静态扫描](00-static-scan.md)，不把历史验收记录算作本次复测。

## 1. 目录结构 (Depth <= 3，已排除锁文件与构建产物)
```text
.
./AGENTS.md
./Cargo.toml
./Dockerfile
./README.md
./clippy.toml
./crates
./crates/vane-core
./crates/vane-core/Cargo.toml
./crates/vane-core/src
./crates/vane-core/tests
./crates/vane-db
./crates/vane-db/Cargo.toml
./crates/vane-db/migrations
./crates/vane-db/src
./crates/vane-db/tests
./crates/vane-drivers
./crates/vane-drivers/Cargo.toml
./crates/vane-drivers/src
./crates/vane-drivers/tests
./crates/vane-proxy
./crates/vane-proxy/Cargo.toml
./crates/vane-proxy/src
./crates/vane-proxy/tests
./crates/vane-server
./crates/vane-server/Cargo.toml
./crates/vane-server/src
./crates/vane-server/tests
./crates/vane-sync
./crates/vane-sync/Cargo.toml
./crates/vane-sync/src
./crates/vane-sync/tests
./data
./data/deployments
./data/deployments/20261204-console-mczaxryi
./data/local-media-proxy
./data/local-media-proxy/README.md
./data/local-media-proxy/backup-20261203T131816Z
./data/local-media-proxy/backup-20261203T132047Z
./data/local-media-proxy/compose.json
./data/local-media-proxy/configure.py
./data/local-media-proxy/emby-auth-repair
./data/local-media-proxy/emby-authentication-live.db
./data/local-media-proxy/emby-authentication-live.db-shm
./data/local-media-proxy/emby-authentication-live.db-wal
./data/local-media-proxy/emby-authentication.db
./data/local-media-proxy/emby-authentication.db-shm
./data/local-media-proxy/emby-authentication.db-wal
./data/local-media-proxy/emby-recovery.json
./data/local-media-proxy/finish_jellyfin.py
./data/local-media-proxy/restore_emby.py
./deploy
./deploy/backup.py
./deploy/fnos
./deploy/fnos/compose.yaml
./deploy/fnos/init.sh
./deploy/tests
./deploy/tests/compose.yml
./deploy/tests/mediainfo_probe.py
./deploy/tests/open115_events_probe.py
./deploy/tests/test_backup.py
./deploy/tests/test_compose_defaults.py
./deploy/tests/test_open115_events_probe.py
./deploy/tests/test_trigger_path.py
./deploy/trigger_path.py
./docker-compose.override.yml
./docker-compose.yml
./docs
./docs/acceptance-0.4-candidate.md
./docs/acceptance-phase1.md
./docs/acceptance-phase2.md
./docs/acceptance-phase3.md
./docs/admin-cli.md
./docs/architecture.md
./docs/audit
./docs/audit/00-repo-snapshot.md
./docs/client-acceptance.md
./docs/competitive-analysis-2026-12.md
./docs/console-refactor.md
./docs/database.md
./docs/deploy-fnos.md
./docs/ecosystem-triggers.md
./docs/jellyfin-web-playback.md
./docs/mediainfo-prewarm.md
./docs/open115-account-settings.md
./docs/open115-events.md
./docs/open115-offline-tasks.md
./docs/open115-single-scan-auth.md
./docs/operations-p0.md
./docs/operations-p1.md
./docs/operations-p2.md
./docs/playback-diagnostics.md
./docs/roadmap-0.4.md
./docs/testing-sync-safety-2026-12-04.md
./docs/upgrade-0.4.md
./docs/validation-0.4.md
./rust-toolchain.toml
./web
./web/README.md
./web/eslint.config.js
./web/index.html
./web/package.json
./web/src
./web/src/api
./web/src/components
./web/src/hooks
./web/src/lib
./web/src/main.tsx
./web/src/pages
./web/src/style.css
./web/tests
./web/tests/console.test.mjs
./web/tsconfig.json
./web/vite.config.js
```

## 2. 代码规模概览
```text
(未安装 tokei/cloc，按常见源码后缀统计文件数)
 169 rs
  42 tsx
  32 md
  17 sql
  14 json
  11 ts
  11 py
   9 toml
   6 tar
   6 db
   5 db-wal
   5 db-shm
   4 log
   3 yml
   2 js
```

## 3. 核心依赖与配置文件摘要（含一级子目录）
### `Cargo.toml`
```
# Vane virtual workspace (docs/architecture.md §1.3).
#
# - `resolver = "3"` is the Edition 2024 resolver; declared explicitly so the
#   member crates inherit feature unification and target-specific behaviour.
# - Workspace-wide lints are the single source of truth; every member crate must
#   opt in with `[lints] workspace = true`.

[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
version = "0.4.0-dev"
edition = "2024"
rust-version = "1.98"

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
```

### `docker-compose.yml`
```
# Vane deployment baseline (docs/architecture.md §1.2, docs/database.md §6).
#
# Topology
#   edge     — user-facing network; only the `vane` container is attached.
#   backend  — internal bridge (no outbound route); `vane` reaches PostgreSQL
#              over it, and the host never publishes 5432.
#
# Secrets come from the gitignored `.env` (see `.env.example`).

services:
  vane:
    # Multi-stage static Dockerfile is delivered with the deployment task.
    build:
      context: .
      args:
        VANE_BUILD_REVISION: ${VANE_BUILD_REVISION:-unknown}
    image: vane:local
    restart: unless-stopped
    environment:
      VANE_DATABASE_URL: postgres://${VANE_PG_USER:-vane}:${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}@postgres:5432/${VANE_PG_DB:-vane}
      VANE_ADMIN_TOKEN: ${VANE_ADMIN_TOKEN:?set VANE_ADMIN_TOKEN in .env}
      # Base URL written into every .strm; must be reachable from the Emby/Jellyfin containers.
      VANE_INTERNAL_BASE: ${VANE_INTERNAL_BASE:?set VANE_INTERNAL_BASE in .env}
      # Optional; when unset the data dir key file (generated on first start) is used.
      VANE_MASTER_KEY: ${VANE_MASTER_KEY:-}
      VANE_METRICS_UNAUTHENTICATED: ${VANE_METRICS_UNAUTHENTICATED:-false}
      VANE_ALERT_WEBHOOK_URL: ${VANE_ALERT_WEBHOOK_URL:-}
      VANE_ALERT_FORMAT: ${VANE_ALERT_FORMAT:-webhook}
      VANE_ALERT_RECIPIENT: ${VANE_ALERT_RECIPIENT:-}
      VANE_PLAYBACK_RULES: ${VANE_PLAYBACK_RULES:-}
      VANE_DIRECT_LINK_REWRITES: ${VANE_DIRECT_LINK_REWRITES:-}
      VANE_SYNC_RUNS_RETENTION_DAYS: ${VANE_SYNC_RUNS_RETENTION_DAYS:-0}
      VANE_SYNC_RUNS_RETENTION_COUNT: ${VANE_SYNC_RUNS_RETENTION_COUNT:-0}
      VANE_WEBHOOK_SECRET: ${VANE_WEBHOOK_SECRET:-}
      VANE_DATA_DIR: /data
      VANE_LOG_LEVEL: ${VANE_LOG_LEVEL:-info}
      # Bind all interfaces *inside* the container; host exposure is controlled by
      # the port mappings below (19799 stays on the host loopback).
      VANE_RESOLVER_LISTEN: 0.0.0.0:19798
      VANE_ADMIN_LISTEN: 0.0.0.0:19799
    volumes:
      - vane-data:/data
      # `.strm` / metadata output tree; must be the same share Emby/Jellyfin mounts.
      - ${VANE_MEDIA_ROOT:?set VANE_MEDIA_ROOT in .env}:/media
    ports:
      # Emby / Jellyfin reverse-proxy entry (docs/architecture.md §3.1).
      - "${VANE_BIND_ADDR:-0.0.0.0}:8097:8097"
      # Internal /p/ resolver: loopback by default. Set a private host interface
      # explicitly for remote media servers; match VANE_INTERNAL_BASE.
      - "${VANE_RESOLVER_BIND_ADDR:-127.0.0.1}:19798:19798"
      # Admin API: bound to the host loopback by default; widen deliberately.
      - "127.0.0.1:19799:19799"
    networks: [edge, backend]
    depends_on:
      postgres:
        condition: service_healthy

  postgres:
    image: postgres:18-alpine
    restart: unless-stopped
    environment:
      POSTGRES_USER: ${VANE_PG_USER:-vane}
      POSTGRES_PASSWORD: ${VANE_PG_PASSWORD:?set VANE_PG_PASSWORD in .env}
      POSTGRES_DB: ${VANE_PG_DB:-vane}
    volumes:
      # PostgreSQL 18 image: PGDATA=/var/lib/postgresql/18/docker, VOLUME /var/lib/postgresql.
      # Do NOT mount at /var/lib/postgresql/data (PG ≤ 17 layout).
      - pgdata:/var/lib/postgresql
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U ${VANE_PG_USER:-vane} -d ${VANE_PG_DB:-vane}"]
      interval: 5s
      timeout: 3s
      retries: 10
    networks: [backend]

networks:
  edge: {}
  backend:
    internal: true

volumes:
  pgdata: {}
  vane-data: {}
```

## 4. 数据库 Schema 与迁移文件索引
```text
./crates/vane-db/migrations/0001_init.sql
./crates/vane-db/migrations/0002_phase2.sql
./crates/vane-db/migrations/0003_alert_cooldowns.sql
./crates/vane-db/migrations/0004_task_prewarm.sql
./crates/vane-db/migrations/0005_resolver_isolation.sql
./crates/vane-db/migrations/0006_panel_controls.sql
./crates/vane-db/migrations/0007_run_progress.sql
./crates/vane-db/migrations/0008_managed_files.sql
./crates/vane-db/migrations/0009_event_sync.sql
./crates/vane-db/migrations/0010_event_batches.sql
./crates/vane-db/migrations/0011_task_sync_options.sql
./crates/vane-db/migrations/0012_targeted_prewarm.sql
./crates/vane-db/migrations/0013_run_retention.sql
./crates/vane-db/migrations/0014_event_observability.sql
./crates/vane-db/migrations/0015_application_settings.sql
./crates/vane-db/migrations/0016_account_115_identities.sql
./crates/vane-db/migrations/0017_route_config_revision.sql
```
