"""Fresh Compose, with a disposable project and no host ports in the drill."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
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
        self.env.update(VANE_ADMIN_TOKEN=uuid.uuid4().hex)

    def compose(self, *args):
        return subprocess.check_output(
            ["docker", "compose", "-p", self.project, "-f", str(self.spec), *args],
            cwd=self.root, env=self.env, text=True, timeout=150)

    def test_settings(self):
        services = json.loads(self.compose("config", "--format", "json"))["services"]
        vane = services["vane"]
        self.assertEqual(vane["environment"]["VANE_INTERNAL_BASE"], "http://vane:19798")
        self.assertEqual({p["published"]: p["target"] for p in vane["ports"]},
                         {"8098": 8097, "19798": 19798, "19799": 19799})
        self.env["VANE_BIND_ADDR"] = "192.168.1.10"
        bound = json.loads(self.compose("config", "--format", "json"))["services"]["vane"]
        self.assertEqual({p["host_ip"] for p in bound["ports"]}, {"192.168.1.10"})
        self.assertFalse(services["postgres"].get("ports"))
        self.assertNotIn("owner", [v["source"] for v in vane["volumes"]])
        self.assertEqual(services["prepare"]["network_mode"], "none")
        self.assertNotIn("build", vane)

    @unittest.skipUnless(IMAGE, "requires local runtime image")
    def test_install_and_recreate(self):
        source = self.spec.read_text().replace("vane:beta1-nas-ip-63a14c6", IMAGE)
        source = source.replace("vane-postgres:18-alpine-21972f9", os.getenv("VANE_TEST_PG_IMAGE", "postgres:18-alpine"))
        source = source[:source.index("    ports:")] + source[source.index("    volumes:"):]
        self.spec.write_text(source.replace("networks:\n  backend:", "networks:\n  default: {internal: true}\n  backend:"))
        self.addCleanup(self.compose, "down", "-v")
        for _ in range(2):
            try:
                self.compose("up", "-d", "--pull", "never", "--force-recreate")
            except subprocess.CalledProcessError:
                print(self.compose("logs", "prepare"))
                raise
            self.compose("exec", "-T", "vane", "sh", "-ec",
                         "test -w /media/Movies && test -w /media/TV && test ! -e /owner/password")
            self.compose("exec", "-T", "vane", "sh", "-ec",
                         "for i in 1 2 3 4 5 6 7 8 9 10; do vane healthcheck && exit 0; sleep 1; done; exit 1")
