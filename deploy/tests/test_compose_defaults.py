"""Render Compose with disposable values; never read the operator's .env."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(shutil.which("docker"), "Docker Compose not installed")
class ComposeExposureTests(unittest.TestCase):
    def config(self, overrides=None, spec="docker-compose.yml"):
        env = {k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_"))}
        env.update(VANE_PG_PASSWORD="fixture", VANE_ADMIN_TOKEN="fixture", VANE_OPEN115_APP_ID="1",
                   VANE_INTERNAL_BASE="http://vane:19798", VANE_MEDIA_ROOT="/tmp/vane-fixture",
                   NAS_IP="192.168.1.10")
        env.update(overrides or {})
        with tempfile.NamedTemporaryFile() as empty_env:
            result = subprocess.run(["docker", "compose", "--env-file", empty_env.name,
                                     "-f", str(ROOT / spec), "config", "--format", "json"],
                                    env=env, cwd=ROOT, capture_output=True, text=True, check=True)
        return json.loads(result.stdout)["services"]["vane"]

    def test_public_playback_bind_does_not_publish_resolver(self):
        ports = {p["target"]: p["host_ip"] for p in self.config({"VANE_BIND_ADDR": "0.0.0.0"})["ports"]}
        self.assertEqual(ports[8097], "0.0.0.0")
        self.assertEqual(ports[19798], "127.0.0.1")
        self.assertEqual(ports[19799], "127.0.0.1")

    def test_private_resolver_interface_is_explicit(self):
        ports = {p["target"]: p["host_ip"] for p in self.config({"VANE_RESOLVER_BIND_ADDR": "192.168.1.10"})["ports"]}
        self.assertEqual(ports[19798], "192.168.1.10")

    def test_app_id_can_be_configured_later_in_the_web_panel(self):
        for spec in ["docker-compose.yml", "deploy/fnos/compose.yaml"]:
            config = self.config({"VANE_OPEN115_APP_ID": ""}, spec=spec)
            self.assertEqual(config["environment"]["VANE_OPEN115_APP_ID"], "")

    def test_fnos_resolver_remains_inside_container_network(self):
        config = self.config(spec="deploy/fnos/compose.yaml")
        self.assertNotIn(19798, [p["target"] for p in config["ports"]])
        self.assertEqual(config["environment"]["VANE_INTERNAL_BASE"], "http://vane:19798")
