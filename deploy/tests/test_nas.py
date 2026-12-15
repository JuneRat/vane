"""Fresh Compose, with a disposable project and no host ports in the drill."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import sys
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
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_", "NAS_IP"))}
        self.env.update(VANE_SETUP_CODE=uuid.uuid4().hex)

    def compose(self, *args):
        return subprocess.check_output(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec), *args],
            cwd=self.root, env=self.env, text=True, timeout=150)

    def test_settings(self):
        services = json.loads(self.compose("config", "--format", "json"))["services"]
        vane = services["vane"]
        self.assertEqual(set(services), {"vane", "postgres", "migrate"})
        self.assertNotIn("ports", services["postgres"])
        self.assertEqual(vane["depends_on"]["migrate"]["condition"], "service_completed_successfully")
        self.assertNotIn("init-password", json.dumps(vane))
        self.assertNotIn("VANE_SETUP_CODE", services["migrate"]["environment"])
        self.assertEqual(vane["command"], ["nas"])
        self.assertEqual({p["published"]: p["target"] for p in vane["ports"]},
                         {"19797": 19797, "19798": 19798, "19799": 19799})
        self.env["VANE_BIND_ADDR"] = "192.168.1.10"
        bound = json.loads(self.compose("config", "--format", "json"))["services"]["vane"]
        self.assertEqual({p["host_ip"] for p in bound["ports"]}, {"192.168.1.10"})
        self.assertNotIn("build", vane)
        key = "VANE_ORGANIZER_WRITE_ENABLED"
        self.assertEqual(vane["environment"][key], "false")
        self.env[key] = "true"
        configured = json.loads(self.compose("config", "--format", "json"))
        self.assertEqual(configured["services"]["vane"]["environment"][key], "true")

    def external_env(self):
        self.env.update(VANE_PG_HOST="fixture", VANE_PG_USER="app_owner", VANE_PG_DB="app_db",
                        VANE_PG_PASSWORD="fixture-owner", VANE_PG_RUNTIME_USER="app_login",
                        VANE_PG_RUNTIME_PASSWORD="fixture-login", VANE_PG_SSLMODE="disable")
        shutil.copyfile(SPEC.with_name("compose.external.yaml"), self.spec)

    def test_external_config(self):
        self.external_env()
        services = json.loads(self.compose("config", "--format", "json"))["services"]
        self.assertEqual(set(services), {"vane", "migrate"})
        self.assertNotIn("fixture-owner", json.dumps(services["vane"]))
        self.assertNotIn("fixture-login", json.dumps(services["migrate"]))
        self.assertEqual(services["migrate"]["environment"]["VANE_PG_EXISTING_ROLE"], "app_login")

    def isolate(self, external):
        (self.root / "media").mkdir()
        if external:
            self.external_env()
        source = self.spec.read_text()
        start = source.index("    ports:")
        source = source[:start] + "    healthcheck: {interval: 1s, retries: 30}\n" + source[source.index("    volumes:", start):]
        source = source.replace("vane:nas-local", IMAGE).replace("restart: unless-stopped", 'restart: "no"')
        if external:
            source += "\n  fixturedata: {}\nnetworks:\n  default: {internal: true}\n"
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
        self.addCleanup(self.compose, "--profile", "backup", "down", "-v")
        self.service = "fixture" if external else "postgres"

    def sql(self, query, db=None):
        user = "postgres" if self.service == "fixture" else "vane"
        return self.compose("exec", "-T", self.service, "psql", "-XAt", "-U", user,
                            "-v", "ON_ERROR_STOP=1", "-d", db or user, "-c", query).strip()

    def request(self, method, path, payload, headers=""):
        body = json.dumps(payload)
        request = (f"{method} /api/v1/{path} HTTP/1.1\r\nHost: localhost:19799\r\n"
                   "Origin: http://localhost:19799\r\nX-Vane-Client: browser\r\n"
                   "Content-Type: application/json\r\nConnection: close\r\n"
                   f"{headers}Content-Length: {len(body)}\r\n\r\n{body}")
        response = subprocess.check_output(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec), "exec", "-T",
             "-u", "vane", "vane", "bash", "-ec",
             "exec 3<>/dev/tcp/127.0.0.1/19799; cat >&3; cat <&3"],
            input=request.encode(), cwd=self.root, env=self.env, timeout=15).decode()
        head, data = response.split("\r\n\r\n", 1)
        return int(head.split()[1]), head, data

    def seed(self, credentials):
        # An empty database cannot prove that the restored master key works.
        status, headers, data = self.request("PUT", "session", credentials)
        self.assertEqual(status, 200)
        cookie = next(h.split(":", 1)[1].strip().split(";")[0] for h in headers.splitlines()
                      if h.lower().startswith("set-cookie: vane_admin_session="))
        csrf = json.loads(data)["csrf_token"]
        status, _, _ = self.request("POST", "media-servers", {
            "name": "restore-fixture", "server_kind": "JELLYFIN", "upstream_url": "http://fixture:8096",
            "api_key": "offline-test-fixture", "route_host": "fixture", "enabled": False,
        }, f"Cookie: {cookie}\r\nX-Vane-CSRF: {csrf}\r\n")
        self.assertIn(status, (200, 201))

    def backup(self, external):
        self.compose("stop", "vane")
        snapshot = self.root / "snapshot"
        snapshot.mkdir(mode=0o700)
        self.compose("cp", "vane:/data/.", str(snapshot))
        tool = [sys.executable, str(SPEC.parents[1] / "backup.py")]
        env = dict(self.env, COMPOSE_FILE=str(self.spec), COMPOSE_PROJECT_NAME=self.project)
        bundle = subprocess.check_output(tool + ["create", str(self.root / "backups"),
            "--data-snapshot", str(snapshot), "--key-mode", "file"] + (["--external"] if external else []),
            cwd=self.root, env=env, text=True, timeout=90).strip()
        self.assertTrue((Path(bundle) / "data/admin.phc").is_file())
        subprocess.run(tool + ["drill", bundle, "--image", IMAGE], cwd=self.root, env=env,
                       check=True, timeout=120)

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_install_and_recreate(self):
        self.isolate(False)
        sql = self.sql

        def login(payload):
            return self.request("PUT", "session", payload)[0]

        credentials = {"password": uuid.uuid4().hex}
        setup = dict(credentials, setup_code=self.env["VANE_SETUP_CODE"])
        for attempt in range(2):
            self.compose("up", "-d", "--pull", "never", "--force-recreate", "--wait", "--wait-timeout", "75")
            self.compose("exec", "-T", "-u", "vane", "vane", "bash", "-ec",
                         "test -w /media/Movies && test -w /media/TV && ! command -v postgres && ! command -v psql && test ! -e /run/vane-init/password && : >/dev/tcp/127.0.0.1/19797")
            self.assertEqual(sql("SELECT count(*) > 0 FROM pg_stat_activity WHERE usename='vane_runtime'"), "t")
            self.assertEqual(sql("SELECT rolsuper FROM pg_roles WHERE rolname='vane_runtime'"), "f")
            self.assertEqual(sql("SELECT to_regclass('output_play_keys')"), "output_play_keys")
            if attempt == 0:
                self.assertEqual(login(credentials), 401)
                self.assertEqual(login(setup), 200)
                self.assertEqual(login(setup), 401)
                sql("CREATE TABLE restart_probe AS SELECT 42 AS answer")
            else:
                self.assertEqual(login(credentials), 200)
                self.assertEqual(sql("SELECT answer FROM restart_probe"), "42")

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
        self.sql("CREATE ROLE app_login LOGIN PASSWORD 'fixture-login'")
        self.sql("CREATE DATABASE app_db OWNER app_owner")

        def query(statement):
            return self.sql(statement, "app_db")

        def migrate_fails():
            with self.assertRaises(subprocess.CalledProcessError):
                self.compose("run", "--rm", "--no-deps", "migrate")
            self.assertEqual(query("SELECT to_regclass('_sqlx_migrations') IS NULL"), "t")

        query("CREATE TABLE unrelated(id int)")
        migrate_fails()
        query("DROP TABLE unrelated")
        query("GRANT CREATE ON SCHEMA public TO app_login")
        migrate_fails()
        query("REVOKE CREATE ON SCHEMA public FROM app_login")
        self.env["VANE_PG_RUNTIME_USER"] = "missing"
        migrate_fails()
        self.env["VANE_PG_RUNTIME_USER"] = "app_login"
        self.compose("up", "-d", "--wait", "--pull", "never", "vane")
        self.assertEqual(query("SELECT COUNT(*) FROM pg_roles WHERE rolname IN ('missing','vane_runtime')"), "0")
        self.assertEqual(query("SELECT count(*) > 0 FROM pg_stat_activity WHERE usename='app_login'"), "t")
        self.assertEqual(query("SELECT has_table_privilege('app_login','_sqlx_migrations','UPDATE')"), "f")
        self.assertEqual(query("SELECT has_table_privilege('app_login','accounts','UPDATE')"), "t")
        self.compose("run", "--rm", "--no-deps", "migrate")
        self.seed(dict(password=uuid.uuid4().hex, setup_code=self.env['VANE_SETUP_CODE']))
        self.backup(True)
        self.compose("run", "--rm", "--no-deps", "vane", "prepare-recovery")
        self.assertEqual(query("SELECT held FROM recovery_admission WHERE singleton"), "t")
