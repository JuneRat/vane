"""Fresh Compose, with a disposable project and no host ports in the drill."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from deploy import nas_backup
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
        self.assertEqual(set(services), {"vane"})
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

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_install_and_recreate(self):
        # Keep the bind mount owned by the runner so it can remove empty
        # container-owned subdirectories during TemporaryDirectory cleanup.
        (self.root / "media").mkdir()
        source = self.spec.read_text().replace("vane:nas-local", IMAGE)
        source = source[:source.index("    ports:")] + "    network_mode: none\n    healthcheck: {interval: 1s, retries: 30}\n" + source[source.index("    volumes:"):]
        self.spec.write_text(source.replace("restart: unless-stopped", 'restart: "no"'))
        self.addCleanup(self.compose, "down", "-v")

        def sql(statement):
            return self.compose("exec", "-T", "-u", "postgres", "vane", "psql", "-XAt",
                                "-v", "ON_ERROR_STOP=1", "-d", "vane", "-c", statement).strip()

        def login(payload):
            body = json.dumps(payload)
            request = ("PUT /api/v1/session HTTP/1.1\r\nHost: localhost:19799\r\n"
                       "Origin: http://localhost:19799\r\nX-Vane-Client: browser\r\n"
                       "Content-Type: application/json\r\nConnection: close\r\n"
                       f"Content-Length: {len(body)}\r\n\r\n{body}")
            status = subprocess.check_output(
                ["docker", "compose", "-p", self.project, "-f", str(self.spec), "exec", "-T",
                 "-u", "vane", "vane", "bash", "-ec",
                 "exec 3<>/dev/tcp/127.0.0.1/19799; cat >&3; head -1 <&3"],
                input=request.encode(), cwd=self.root, env=self.env, timeout=15)
            return int(status.split()[1])

        credentials = {"password": uuid.uuid4().hex}
        setup = dict(credentials, setup_code=self.env["VANE_SETUP_CODE"])
        for attempt in range(2):
            try:
                self.compose("up", "-d", "--pull", "never", "--force-recreate", "--wait", "--wait-timeout", "75")
            except subprocess.CalledProcessError:
                print(self.compose("logs", "vane"))
                raise
            self.compose("exec", "-T", "-u", "vane", "vane", "bash", "-ec",
                         "test -w /media/Movies && test -w /media/TV && test ! -r /var/lib/postgresql/18/docker/PG_VERSION && : >/dev/tcp/127.0.0.1/19797")
            self.assertEqual(sql("SHOW listen_addresses"), "127.0.0.1")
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

        container = self.compose("ps", "-q", "vane").strip()
        snapshot = self.root / "cold"
        restored = self.root / "restored"
        with self.assertRaises(ValueError):
            nas_backup.create(container, snapshot)
        (self.root / "media" / "probe.strm").write_text("fixture")
        self.compose("stop", "vane")
        nas_backup.create(container, snapshot)
        image = json.loads((snapshot / "manifest.json").read_text())["image"]
        with self.assertRaises(ValueError):
            nas_backup.restore(snapshot, "sha256:" + "0"*64, restored)
        self.assertFalse(restored.exists())

        def clean_restore():
            if (restored / "compose.yaml").exists():
                nas_backup.docker("compose", "-f", str(restored / "compose.yaml"), "down", env=self.env)
            if (restored / "restore-id").exists():
                label = "label=vane.restore=" + (restored / "restore-id").read_text().strip()
                for volume in nas_backup.docker("volume", "ls", "-q", "--filter", label).splitlines():
                    nas_backup.docker("volume", "rm", volume)
        self.addCleanup(clean_restore)
        nas_backup.restore(snapshot, image, restored)
        def isolated(*args):
            return nas_backup.docker("compose", "-f", str(restored / "compose.yaml"), *args, env=self.env)
        try:
            isolated("up", "-d", "--pull", "never", "--wait", "--wait-timeout", "80")
        except subprocess.CalledProcessError:
            print(isolated("logs", "vane"))
            raise
        self.assertEqual(isolated("exec", "-T", "vane", "cat", "/media/probe.strm"), "fixture")
        self.assertEqual(isolated("exec", "-T", "-u", "postgres", "vane", "psql", "-XAt", "-d", "vane",
                                  "-c", "SELECT answer FROM restart_probe; SELECT epoch FROM recovery_admission WHERE held"),
                         "42\n" + (restored / "restore-id").read_text().strip())
        isolated("stop")
        self.compose("up", "-d", "--no-recreate", "--pull", "never", "--wait", "--wait-timeout", "75", "vane")
        self.assertEqual(self.compose("ps", "-q", "vane").strip(), container)
        self.assertEqual(login(credentials), 200)
        self.assertEqual(sql("SELECT count(*) FROM recovery_admission WHERE held"), "0")

        sql("UPDATE _sqlx_migrations SET checksum='invalid'")
        self.compose("restart", "vane")
        with self.assertRaises(subprocess.CalledProcessError):
            self.compose("wait", "vane")
        self.assertIn("database migration or runtime provisioning failed", self.compose("logs", "vane"))
