"""Fresh Compose, with a disposable project and no host ports in the drill."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

SPEC = Path(__file__).resolve().parents[1] / "nas/compose.yaml"
IMAGE = os.getenv("VANE_TEST_RUNTIME_IMAGE")


@unittest.skipUnless(shutil.which("docker"), "Docker Compose required")
class NasInstall(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.spec = self.root / "compose.yaml"
        shutil.copyfile(SPEC, self.spec)
        self.project = "vane-nas-" + uuid.uuid4().hex[:14]
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_", "NAS_IP", "PUID", "PGID"))}

    def compose(self, *args):
        return subprocess.check_output(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec), *args],
            cwd=self.root, env=self.env, text=True, timeout=150)

    def rejected(self, expected, *args):
        result = subprocess.run(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec),
             "run", "--rm", "--no-deps", "-T", *args],
            cwd=self.root, env=self.env, text=True, capture_output=True, timeout=45)
        self.assertNotEqual(result.returncode, 0)
        output = result.stdout + result.stderr
        for secret in ("postgres://", "fixture-owner", self.env.get("VANE_ADMIN_PASSWORD", "never-present")):
            if secret:
                self.assertNotIn(secret, output)
        self.assertIn(expected, output)

    def test_settings(self):
        # Default template must render with zero required environment variables.
        services = json.loads(self.compose("config", "--format", "json"))["services"]
        vane = services["vane"]
        self.assertEqual(set(services), {"vane", "postgres"})
        self.assertNotIn("ports", services["postgres"])
        effective = [line for line in self.spec.read_text().splitlines()
                     if line.strip() and not line.lstrip().startswith("#")]
        self.assertLessEqual(len(effective), 30)
        db = services["postgres"]
        self.assertEqual(set(db["networks"]), {"backend"})
        self.assertTrue(json.loads(self.compose("config", "--format", "json"))["networks"]["backend"]["internal"])
        self.assertEqual(db["environment"]["POSTGRES_PASSWORD"], vane["environment"]["PGPASSWORD"])
        self.assertTrue(vane["environment"]["PGPASSWORD"])
        for name, host, target in (("postgres", "postgres", "/var/lib/postgresql"),
                                   ("vane", "data", "/data"), ("vane", "media", "/media")):
            mounts = {v["target"]: v for v in services[name]["volumes"]}
            self.assertEqual(mounts[target]["type"], "bind")
            self.assertEqual(Path(mounts[target]["source"]).resolve(), (self.root / host).resolve())
        self.assertNotIn("depends_on", vane)
        self.assertEqual({p["published"]: p["target"] for p in vane["ports"]},
                         {"10032": 10032, "10033": 10033})
        self.assertEqual(vane["environment"]["PUID"], "1000")
        self.assertEqual(vane["environment"]["PGID"], "1000")
        self.env["VANE_BIND_ADDR"] = "192.168.1.10"
        bound = json.loads(self.compose("config", "--format", "json"))["services"]["vane"]
        self.assertEqual({p["host_ip"] for p in bound["ports"]}, {"192.168.1.10"})
        self.assertNotIn("build", vane)
        self.assertNotIn("VANE_ORGANIZER_WRITE_ENABLED", vane["environment"])

    def test_panel_edits_keep_container_paths_and_private_database(self):
        source = self.spec.read_text().replace("10032:10032", "21032:10032").replace("10033:10033", "21033:10033")
        for name in ("data", "postgres", "media"):
            source = source.replace(f"./{name}:", f"./custom/{name}:")
        self.spec.write_text(source)
        self.env["VANE_PG_PASSWORD"] = uuid.uuid4().hex
        services = json.loads(self.compose("config", "--format", "json"))["services"]
        self.assertEqual({p["published"]: p["target"] for p in services["vane"]["ports"]},
                         {"21032": 10032, "21033": 10033})
        self.assertNotIn("ports", services["postgres"])
        for name, host, target in (("postgres", "postgres", "/var/lib/postgresql"),
                                   ("vane", "data", "/data"), ("vane", "media", "/media")):
            mounts = {v["target"]: v for v in services[name]["volumes"]}
            self.assertEqual(Path(mounts[target]["source"]).resolve(), (self.root / "custom" / host).resolve())
        self.assertEqual(services["postgres"]["environment"]["POSTGRES_PASSWORD"], self.env["VANE_PG_PASSWORD"])
        self.assertEqual(services["vane"]["environment"]["PGPASSWORD"], self.env["VANE_PG_PASSWORD"])

    def external_env(self):
        self.env.update(
            VANE_DATABASE_URL="postgres://app_owner:fixture-owner@fixture:5432/app_db?sslmode=disable",
            VANE_ADMIN_PASSWORD=uuid.uuid4().hex,
        )
        shutil.copyfile(SPEC.with_name("compose.external.yaml"), self.spec)

    def test_external_config(self):
        self.external_env()
        rendered = json.loads(self.compose("config", "--format", "json"))
        services = rendered["services"]
        self.assertEqual(set(services), {"vane"})
        self.assertNotIn("secrets", rendered)
        self.assertEqual({p["published"]: p["target"] for p in services["vane"]["ports"]},
                         {"10032": 10032, "10033": 10033})

    def isolate(self, external):
        (self.root / "media").mkdir()
        (self.root / "data").mkdir()
        if external:
            self.external_env()
        source = self.spec.read_text()
        start = source.index("    ports:")
        source = source[:start] + "    healthcheck: {interval: 1s, retries: 30}\n" + source[source.index("    volumes:", start):]
        source, replaced = re.subn(
            r"(?m)^    image: (?:\$\{VANE_IMAGE:-[^}]+\}|vane:nas-local)$",
            "    image: " + IMAGE,
            source,
        )
        self.assertEqual(replaced, 1)
        source = source.replace("restart: unless-stopped", 'restart: "no"')
        if external:
            source += "\nvolumes:\n  fixturedata: {}\nnetworks:\n  default: {internal: true}\n"
            source = source.replace("services:\n", """services:
  fixture:
    image: postgres:18-alpine
    environment:
      POSTGRES_PASSWORD: fixture-admin
    volumes:
      - fixturedata:/var/lib/postgresql
    healthcheck:
      test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "postgres"]
      interval: 1s
      retries: 30
""", 1)
        else:
            source = source.replace("networks:\n  backend:", "networks:\n  default: {internal: true}\n  backend:")
        self.spec.write_text(source)
        self.addCleanup(self.cleanup_bind_mounts)
        self.addCleanup(self.compose, "--profile", "backup", "down", "-v")
        self.service = "fixture" if external else "postgres"

    def cleanup_bind_mounts(self):
        # On Linux runners (e.g. UID 1001), container-chowned PUID 1000 bind mounts
        # cannot be unlinked directly by the unprivileged host user during tearDown.
        if IMAGE and any((self.root / name).exists() for name in ("data", "media", "postgres")):
            subprocess.run(
                ["docker", "run", "--rm", "-u", "0:0", "-v", f"{self.root}:/cleanup",
                 "--entrypoint", "rm", IMAGE, "-rf", "/cleanup/data", "/cleanup/media", "/cleanup/postgres"],
                check=False, capture_output=True, timeout=30)

    def sql(self, query, db=None):
        user = "postgres" if self.service == "fixture" else "vane"
        return self.compose("exec", "-T", self.service, "psql", "-XAt", "-U", user,
                            "-v", "ON_ERROR_STOP=1", "-d", db or user, "-c", query).strip()

    def raw_request(self, method, target, body="", headers=""):
        request = (f"{method} {target} HTTP/1.1\r\nHost: localhost:10032\r\n"
                   "Origin: http://localhost:10032\r\nX-Vane-Client: browser\r\n"
                   "Content-Type: application/json\r\nConnection: close\r\n"
                   f"{headers}Content-Length: {len(body)}\r\n\r\n{body}")
        response = subprocess.check_output(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec), "exec", "-T",
             "-u", "1000:1000", "vane", "bash", "-ec",
             "exec 3<>/dev/tcp/127.0.0.1/10032; cat >&3; cat <&3"],
            input=request.encode(), cwd=self.root, env=self.env, timeout=15).decode()
        head, data = response.split("\r\n\r\n", 1)
        return int(head.split()[1]), head, data

    def request(self, method, path, payload, headers=""):
        body = json.dumps(payload) if payload is not None else ""
        target = "/healthz" if path == "healthz" else f"/api/v1/{path}"
        return self.raw_request(method, target, body, headers)

    def login_session(self, credentials):
        status, headers, data = self.request("PUT", "session", credentials)
        self.assertEqual(status, 200)
        cookie = next(h.split(":", 1)[1].strip().split(";")[0] for h in headers.splitlines()
                      if h.lower().startswith("set-cookie: vane_admin_session="))
        csrf = json.loads(data)["csrf_token"]
        return f"Cookie: {cookie}\r\nX-Vane-CSRF: {csrf}\r\n"

    def seed(self, credentials):
        auth = self.login_session(credentials)
        status, _, _ = self.request("POST", "media-servers", {
            "name": "restore-fixture", "server_kind": "JELLYFIN", "upstream_url": "http://fixture:8096",
            "api_key": "offline-test-fixture", "route_host": "fixture", "enabled": False,
        }, auth)
        self.assertIn(status, (200, 201))

    def restart_database(self):
        container = self.compose("ps", "-q", "vane").strip()
        self.compose("stop", self.service)
        status, _, body = self.request("GET", "healthz", None)
        self.assertEqual(status, 503)
        self.assertEqual(json.loads(body)["database"], "down")
        self.compose("up", "-d", "--wait", "--no-recreate", self.service)
        for _ in range(20):
            status, _, body = self.request("GET", "healthz", None)
            if status == 200:
                break
            time.sleep(0.5)
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["database"], "up")
        self.assertEqual(self.compose("ps", "-q", "vane").strip(), container)
        self.rejected("recovery", "vane", "prepare-recovery")

    def backup(self, external, *, empty=False):
        self.compose("stop", "vane")
        snapshot = self.root / ("empty" if empty else "snapshot")
        snapshot.mkdir(mode=0o700)
        self.compose("cp", "vane:/data/.", str(snapshot))
        tool = [sys.executable, str(SPEC.parents[1] / "backup.py")]
        env = dict(self.env, COMPOSE_FILE=str(self.spec), COMPOSE_PROJECT_NAME=self.project)
        bundle = subprocess.check_output(tool + ["create", str(self.root / "backups"),
            "--data-snapshot", str(snapshot)] + (["--external"] if external else ["--pg-service", self.service]),
            cwd=self.root, env=env, text=True, timeout=90).strip()
        self.assertTrue((Path(bundle) / "data/admin.phc").is_file())
        output = subprocess.check_output(tool + ["drill", bundle, "--image", IMAGE],
                                         cwd=self.root, env=env, text=True, timeout=120)
        self.assertIn("Master key verified", output)
        self.assertIn(f"0 accounts, {0 if empty else 1} media servers", output)
        if empty:
            wrong = self.root / "wrong-key"
            wrong.write_bytes(b"x" * 32)
            self.rejected("master key check failed", "-v", f"{wrong}:/data/master.key:ro",
                          "vane", "verify-restore")
            self.compose("up", "-d", "--no-recreate", "--wait", "--no-deps", "vane")

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_delayed_database_and_renamed_service(self):
        self.isolate(False)
        self.service = "db-custom"
        source = self.spec.read_text().replace("  postgres:\n", "  db-custom:\n").replace("@postgres:", "@db-custom:")
        self.spec.write_text(source)
        self.compose("up", "-d", "--no-deps", "vane")
        container = self.compose("ps", "-q", "vane").strip()
        self.assertTrue(container)
        for _ in range(40):
            if "retrying in" in self.compose("logs", "vane"):
                break
            time.sleep(0.5)
        else:
            self.fail("no startup retry while database was unavailable")
        self.compose("up", "-d", "--no-recreate", "--wait", "--wait-timeout", "75")
        self.assertEqual(container, self.compose("ps", "-q", "vane").strip())
        self.backup(False, empty=True)
        self.compose("stop", "vane")
        self.rejected("missing master.key", "-e", "VANE_DATA_DIR=/tmp/unpaired", "vane", "all")
        self.rejected("VANE_ADMIN_PASSWORD requires", "-e", "VANE_ADMIN_PASSWORD=weak", "vane", "all")
        # An administrator who lost the initial output can recover without the temporary password.
        self.env["VANE_ADMIN_PASSWORD"] = uuid.uuid4().hex
        self.compose("up", "-d", "--wait", "--no-deps", "vane")
        self.login_session({"password": self.env["VANE_ADMIN_PASSWORD"]})

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_install_and_recreate(self):
        # True zero-env install: no VANE_ADMIN_PASSWORD supplied; temporary password shown once.
        self.isolate(False)
        sql = self.sql

        def login(payload):
            return self.request("PUT", "session", payload)[0]

        credentials = {"password": uuid.uuid4().hex}
        for attempt in range(2):
            self.compose("up", "-d", "--pull", "never", "--force-recreate", "--wait", "--wait-timeout", "75")
            # Process runs as PUID 1000 (not root), :10032 & :10033 open, :20000 closed, empty /media gets Movies/TV.
            self.compose("exec", "-T", "-u", "1000:1000", "vane", "bash", "-ec",
                         "test -d /media/Movies && test -d /media/TV "
                         "&& ! command -v postgres && ! command -v psql "
                         "&& : >/dev/tcp/127.0.0.1/10032 && : >/dev/tcp/127.0.0.1/10033 "
                         "&& ! (: >/dev/tcp/127.0.0.1/20000) 2>/dev/null "
                         "&& pid=$(grep -lx vane /proc/[0-9]*/comm | head -n1 | cut -d/ -f3) "
                         "&& test -n \"$pid\" && grep -q '^Uid:[[:space:]]*1000[[:space:]]' \"/proc/$pid/status\"")
            # Embedded /p/* on :10032 is routed without admin auth and returns resolver 404 (not 401/HTML).
            p_status, p_head, _ = self.raw_request("GET", "/p/115/42/missingkey.mkv")
            self.assertEqual(p_status, 404)
            self.assertIn("x-vane-error:", p_head.lower())
            self.assertEqual(sql("SELECT to_regclass('output_play_keys') IS NULL"), "t")
            logs = self.compose("logs", "vane")
            if attempt == 0:
                match = re.search(r"首次登录临时密码:\s*([0-9a-f]{32})", logs)
                self.assertIsNotNone(match, "first boot must provide the temporary password")
                temporary = match.group(1)
                setup = dict(credentials, temporary_password=temporary)
                self.assertEqual(login({"password": temporary}), 401)
                self.assertEqual(self.request("GET", "overview", None)[0], 401)
                self.compose("up", "-d", "--force-recreate", "--no-deps", "--wait", "vane")
                self.assertNotIn("首次登录临时密码", self.compose("logs", "vane"))
                self.assertEqual(login({"password": temporary}), 401)
                self.assertEqual(login(credentials), 401)
                self.assertEqual(login(setup), 200)
                self.assertEqual(login(setup), 401)
                sql("CREATE TABLE restart_probe AS SELECT 42 AS answer")
            else:
                self.assertNotIn("首次登录临时密码", logs)
                self.assertEqual(login(credentials), 200)
                self.assertEqual(sql("SELECT answer FROM restart_probe"), "42")

        # Online password rotation works even with VANE_ADMIN_PASSWORD unset.
        auth = self.login_session(credentials)
        rotated = {"password": uuid.uuid4().hex}
        status, _, _ = self.request("POST", "session/password", {
            "current_password": credentials["password"],
            "new_password": rotated["password"],
        }, auth)
        self.assertEqual(status, 200)
        self.assertEqual(login(credentials), 401)
        self.assertEqual(login(rotated), 200)
        credentials = rotated

        previous = self.login_session(credentials)
        self.env["VANE_ADMIN_PASSWORD"] = uuid.uuid4().hex
        self.compose("up", "-d", "--wait", "--no-deps", "vane")
        self.assertEqual(self.request("GET", "overview", None, previous)[0], 401)
        self.assertEqual(login(credentials), 401)
        credentials = {"password": self.env["VANE_ADMIN_PASSWORD"]}
        managed = self.login_session(credentials)
        self.assertEqual(self.request("POST", "session/password", {
            "current_password": credentials["password"], "new_password": uuid.uuid4().hex
        }, managed)[0], 409)
        self.assertNotIn(credentials["password"], self.compose("logs", "vane"))
        del self.env["VANE_ADMIN_PASSWORD"]
        self.compose("up", "-d", "--wait", "--no-deps", "vane")
        self.assertEqual(login(credentials), 200)
        self.assertEqual(sql("SELECT answer FROM restart_probe"), "42")
        self.backup(False, empty=True)
        self.restart_database()
        self.seed(credentials)
        self.backup(False)
        self.compose("up", "-d", "--no-recreate", "--wait", "--no-deps", "vane")
        self.assertEqual(login(credentials), 200)
        self.compose("stop", "vane")
        sql("UPDATE _sqlx_migrations SET checksum='invalid'")
        with self.assertRaises(subprocess.CalledProcessError):
            self.compose("up", "-d", "--wait", "--pull", "never", "vane")
        self.assertFalse(self.compose("ps", "-q", "vane").strip())

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_external(self):
        self.isolate(True)
        self.compose("up", "-d", "--wait", "--pull", "never", "fixture")
        self.sql("CREATE ROLE app_owner LOGIN PASSWORD 'fixture-owner'")
        self.sql("CREATE DATABASE app_db OWNER app_owner")

        def query(statement):
            return self.sql(statement, "app_db")

        def migrate_fails(reason):
            self.rejected(reason, "vane", "migrate")
            self.assertEqual(query("SELECT to_regclass('_sqlx_migrations') IS NULL"), "t")

        self.env["VANE_DATABASE_URL"] = "postgres://app_owner:fixture-owner-wrong@fixture:5432/app_db?sslmode=disable"
        migrate_fails("PG_AUTH:")
        self.rejected("PG_AUTH:", "-e", "VANE_WAIT_FOR_POSTGRES=1", "vane", "migrate")
        self.env["VANE_DATABASE_URL"] = "postgres://app_owner:fixture-owner@fixture:5433/app_db?sslmode=disable"
        migrate_fails("PG_CONNECTION:")
        self.env["VANE_DATABASE_URL"] = "postgres://app_owner:fixture-owner@fixture:5432/app_db?sslmode=disable"
        query("REVOKE CREATE ON SCHEMA public FROM pg_database_owner")
        migrate_fails("PG_PERMISSION:")
        query("GRANT CREATE ON SCHEMA public TO pg_database_owner")
        query("CREATE TABLE unrelated(id int)")
        migrate_fails("PG_TARGET:")
        query("DROP TABLE unrelated")

        self.compose("up", "-d", "--wait", "--pull", "never", "vane")
        self.assertNotIn(self.env["VANE_ADMIN_PASSWORD"], self.compose("logs", "vane"))
        self.assertEqual(query("SELECT count(*) > 0 FROM pg_stat_activity WHERE usename='app_owner'"), "t")
        self.compose("stop", "vane")
        self.compose("run", "--rm", "--no-deps", "vane", "migrate")
        self.compose("up", "-d", "--wait", "--no-deps", "vane")
        credentials = {"password": self.env["VANE_ADMIN_PASSWORD"]}
        self.login_session(credentials)
        self.backup(True, empty=True)
        self.restart_database()
        self.seed(credentials)
        self.backup(True)
        self.compose("run", "--rm", "--no-deps", "vane", "prepare-recovery")
        self.assertEqual(query("SELECT held FROM recovery_admission WHERE singleton"), "t")
