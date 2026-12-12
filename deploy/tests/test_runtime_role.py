"""Opt-in image/Compose rehearsal; owns and cleans a unique project and volumes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import uuid

ROOT = Path(__file__).resolve().parents[2]
IMAGE = os.environ.get("VANE_TEST_RUNTIME_IMAGE")


@unittest.skipUnless(IMAGE, "set VANE_TEST_RUNTIME_IMAGE to a newly built Vane image")
class RuntimeRoleDrill(unittest.TestCase):
    def test_new_volume_runtime_backup_and_existing_volume_recreation(self):
        with tempfile.TemporaryDirectory(prefix="vane-role-drill-") as directory:
            root = Path(directory)
            media = root / "media"
            media.mkdir(mode=0o777)
            media.chmod(0o777)
            empty_env = root / "empty.env"
            empty_env.write_text("")
            project = "vane-role-drill-" + uuid.uuid4().hex[:12]
            env = {k: v for k, v in os.environ.items()
                   if not k.startswith(("VANE_", "COMPOSE_", "PG"))}
            env.update(VANE_PG_PASSWORD="admin-role-fixture",
                       VANE_PG_RUNTIME_PASSWORD="runtime-role-fixture",
                       VANE_ADMIN_TOKEN="admin-token-fixture",
                       VANE_INTERNAL_BASE="http://vane:19798",
                       VANE_MEDIA_ROOT=str(media))
            rendered = subprocess.run(
                ["docker", "compose", "--env-file", str(empty_env), "-p", project,
                 "-f", str(ROOT / "docker-compose.yml"), "config", "--format", "json"],
                env=env, capture_output=True, check=True, text=True)
            config = json.loads(rendered.stdout)
            for service in ["vane", "migrate"]:
                config["services"][service].pop("build", None)
                config["services"][service]["image"] = IMAGE
                config["services"][service].pop("ports", None)
            # Isolated test has no egress, published ports, accounts or live media.
            config["networks"]["edge"]["internal"] = True
            config["services"]["postgres"]["healthcheck"]["interval"] = "1s"
            config["services"]["vane"]["healthcheck"] = {
                "test": ["CMD", "vane", "healthcheck"], "interval": "1s",
                "timeout": "3s", "retries": 30}
            spec = root / "compose.json"
            spec.write_text(json.dumps(config))
            base = ["docker", "compose", "--env-file", str(empty_env),
                    "-p", project, "-f", str(spec)]

            def compose(*args, **kwargs):
                return subprocess.run(base + list(args), env=env,
                                      capture_output=True, check=True, timeout=120, **kwargs)

            def sql(statement):
                return compose("exec", "-T", "postgres", "psql", "-U", "vane",
                               "-d", "vane", "-At", "-v", "ON_ERROR_STOP=1",
                               "-c", statement, text=True).stdout.strip()

            def healthy():
                for _ in range(60):
                    result = subprocess.run(base + ["exec", "-T", "vane", "vane", "healthcheck"],
                                            env=env, capture_output=True, timeout=5)
                    if result.returncode == 0:
                        return
                    time.sleep(1)
                self.fail("isolated Vane did not become healthy")

            def authenticate(user, password, succeeds):
                result = subprocess.run(base + ["exec", "-T", "-e", "PGPASSWORD=" + password,
                                               "postgres", "psql", "-h", "postgres",
                                               "-U", user, "-d", "vane", "-Atc", "SELECT 1"],
                                        env=env, capture_output=True, timeout=5)
                self.assertEqual(result.returncode == 0, succeeds)

            try:
                compose("up", "-d", "--no-build", "--pull", "never")
                healthy()
                self.assertEqual(sql("SELECT rolsuper FROM pg_roles WHERE rolname='vane_runtime'"), "f")
                self.assertEqual(sql("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE usename='vane_runtime')"), "t")
                # Check the actual runtime container has only its own DB password.
                compose("exec", "-T", "vane", "sh", "-ec",
                        'test "$PGPASSWORD" = runtime-role-fixture && test -z "${VANE_PG_PASSWORD:-}"')
                # A disabled fixture server gives verify-restore a real sealed
                # credential to check. An empty DB cannot prove the key matches.
                server = compose("exec", "-T", "postgres", "wget", "-qO-",
                                 "--header", "Authorization: Bearer admin-token-fixture",
                                 "--header", "Content-Type: application/json",
                                 "--post-data", json.dumps({"name": "restore-fixture",
                                 "server_kind": "JELLYFIN", "upstream_url": "http://fixture:8096",
                                 "api_key": "restore-api-key-fixture", "route_host": "fixture",
                                 "enabled": False}),
                                 "http://vane:19799/api/v1/media-servers", text=True)
                self.assertFalse(json.loads(server.stdout)["enabled"])
                sql("CREATE TABLE preservation_probe(value text); INSERT INTO preservation_probe VALUES('preserved')")
                compose("run", "--rm", "migrate")
                authenticate("vane_runtime", "runtime-role-fixture", True)
                authenticate("vane", "runtime-role-fixture", False)
                compose("stop", "vane")
                snapshot = root / "data-snapshot"
                snapshot.mkdir(mode=0o700)
                compose("cp", "vane:/data/.", str(snapshot))
                backup_env = dict(env, COMPOSE_FILE=str(spec), COMPOSE_PROJECT_NAME=project,
                                  COMPOSE_ENV_FILES=str(empty_env), COMPOSE_DISABLE_ENV_FILE="1")
                backup = subprocess.run(["python3", str(ROOT / "deploy/backup.py"), "create", str(root / "backups"),
                                        "--data-snapshot", str(snapshot), "--key-mode", "file"],
                                        env=backup_env, cwd=root, capture_output=True, text=True,
                                        check=True, timeout=60)
                bundle = Path(backup.stdout.strip())
                self.assertTrue((bundle / "vane.dump").is_file())
                self.assertEqual(len((bundle / "data/master.key").read_bytes()), 32)
                # Recreate only this project's DB container, retaining its named volume.
                compose("rm", "--stop", "--force", "postgres")
                config["services"]["postgres"]["environment"]["POSTGRES_PASSWORD"] = "changed-init-fixture"
                spec.write_text(json.dumps(config))
                compose("up", "-d", "--wait", "postgres")
                authenticate("vane", "admin-role-fixture", True)
                authenticate("vane", "changed-init-fixture", False)
                self.assertEqual(sql("SELECT value FROM preservation_probe"), "preserved")
                compose("run", "--rm", "migrate")
                compose("up", "-d", "--no-build", "--pull", "never", "vane")
                healthy()
                # Restore with maintenance identity, reapply grants, then boot restricted Vane.
                compose("stop", "vane")
                compose("exec", "-T", "postgres", "pg_restore", "--clean", "--if-exists",
                        "--single-transaction", "--no-owner", "--no-acl", "-U", "vane", "-d", "vane",
                        input=(bundle / "vane.dump").read_bytes())
                compose("run", "--rm", "migrate")
                compose("run", "--rm", "--no-deps", "vane", "verify-restore")
                compose("run", "--rm", "--no-deps", "vane", "prepare-recovery")
                self.assertEqual(sql("SELECT held FROM recovery_admission WHERE singleton"), "t")
                epoch = sql("SELECT epoch FROM recovery_admission WHERE singleton")
                compose("run", "--rm", "--no-deps", "vane", "prepare-recovery")
                self.assertEqual(sql("SELECT epoch FROM recovery_admission WHERE singleton"), epoch)
                compose("up", "-d", "--no-build", "--pull", "never", "vane")
                healthy()
                self.assertEqual(sql("SELECT held FROM recovery_admission WHERE singleton"), "t")
                self.assertEqual(sql("SELECT value FROM preservation_probe"), "preserved")
                compose("exec", "-T", "vane", "vane", "admin", "recovery", "status")
                print("Actual Compose: new volume, one-shot migration, runtime login/health, backup.py, "
                      "named-volume recreation preserving old password/data, pg_restore, offline recovery protection and restricted runtime restart passed")
            finally:
                compose("down", "--volumes", "--remove-orphans")


if __name__ == "__main__":
    unittest.main()
