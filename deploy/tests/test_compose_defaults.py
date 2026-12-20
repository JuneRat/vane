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
    def config(self, overrides=None, spec="docker-compose.yml", all_services=False):
        env = {k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_"))}
        env.update(VANE_PG_PASSWORD="fixture", VANE_PG_RUNTIME_PASSWORD="runtime-fixture", VANE_ADMIN_TOKEN="fixture",
                   VANE_INTERNAL_BASE="http://vane:20001", VANE_MEDIA_ROOT="/tmp/vane-fixture")
        env.update(overrides or {})
        with tempfile.NamedTemporaryFile() as empty_env:
            result = subprocess.run(["docker", "compose", "--env-file", empty_env.name,
                                     "-f", str(ROOT / spec), "config", "--format", "json"],
                                    env=env, cwd=ROOT, capture_output=True, text=True, check=True)
        services = json.loads(result.stdout)["services"]
        return services if all_services else services["vane"]

    def test_database_password_remains_raw_outside_the_uri(self):
        password = "synthetic:#/?%@+$'\\ space"
        services = self.config({"VANE_PG_PASSWORD": password, "VANE_PG_RUNTIME_PASSWORD": "runtime-" + password}, all_services=True)
        env = services["vane"]["environment"]
        # Canonical Compose output escapes dollars for safe re-parsing.
        self.assertEqual(env["PGPASSWORD"], ("runtime-" + password).replace("$", "$$"))
        self.assertEqual(services["postgres"]["environment"]["POSTGRES_PASSWORD"], password.replace("$", "$$"))
        self.assertEqual(env["VANE_DATABASE_URL"], "postgres://vane_runtime@postgres:5432/vane")
        self.assertNotIn(password, env["VANE_DATABASE_URL"])
        self.assertEqual(env["VANE_SKIP_MIGRATE"], "1")
        self.assertEqual(services["migrate"]["environment"]["PGPASSWORD"], password.replace("$", "$$"))
        self.assertEqual(services["migrate"]["command"], ["migrate"])
        self.assertEqual(services["vane"]["depends_on"]["migrate"]["condition"], "service_completed_successfully")
        self.assertNotIn("VANE_PG_RUNTIME_PASSWORD", env)
        self.assertFalse(services["migrate"].get("volumes"))

    def test_public_playback_bind_keeps_admin_and_resolver_on_loopback(self):
        ports = {p["target"]: p["host_ip"] for p in self.config({"VANE_BIND_ADDR": "0.0.0.0"})["ports"]}
        self.assertEqual(ports, {10032: "0.0.0.0", 20001: "127.0.0.1"})

    def test_private_admin_interface_is_explicit(self):
        ports = {p["target"]: p["host_ip"] for p in self.config({"VANE_ADMIN_BIND_ADDR": "192.168.1.10"})["ports"]}
        self.assertEqual(ports[20001], "192.168.1.10")

    def test_app_id_is_never_forwarded_from_startup_configuration(self):
        config = self.config({"VANE_OPEN115_APP_ID": "100197369"})
        self.assertNotIn("VANE_OPEN115_APP_ID", config["environment"])
