import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import backup


class CurrentBackupTests(unittest.TestCase):
    def test_backup_requires_exact_embedded_migration_versions(self):
        migrations = Path(__file__).resolve().parents[2] / "crates/vane-db/migrations"
        versions = {p.name.split("_", 1)[0] for p in migrations.glob("*.sql")}
        self.assertEqual(backup.SCHEMA_VERSIONS, versions)
        for version in versions:
            with self.subTest(missing=version), self.assertRaisesRegex(ValueError, "unsupported"):
                backup.validate_schema({"migrations": dict.fromkeys(versions - {version}, "digest")})

    def test_unsupported_schema_is_rejected(self):
        for migrations in ({}, {"40": "digest"},
                           dict.fromkeys(("2026121201", "2026122001", "2026122002"), "digest"), dict.fromkeys(backup.SCHEMA_VERSIONS, None),
                           dict.fromkeys(backup.SCHEMA_VERSIONS | {"40"}, "digest")):
            with self.subTest(migrations=migrations):
                with self.assertRaisesRegex(ValueError, "unsupported"):
                    backup.validate_schema({"migrations": migrations})

    def test_snapshot_reads_every_current_inventory_in_one_exported_snapshot(self):
        inventory = {"migrations": dict.fromkeys(backup.SCHEMA_VERSIONS, "digest")}
        values = {key: (7 if decode is int else {"count": 7})
                  for key, query, decode in backup.INVENTORY_QUERIES}
        lines = ["snapshot-id", json.dumps(inventory)]
        lines += [str(values[key]) if decode is int else json.dumps(values[key])
                  for key, query, decode in backup.INVENTORY_QUERIES]

        class Session:
            def __init__(self):
                self.stdin = io.StringIO()
                self.stdout = io.StringIO("\n".join(lines) + "\n")
            def __enter__(self):
                return self
            def __exit__(self, *args):
                return False
            def wait(self):
                return 0

        commands = []
        with tempfile.TemporaryDirectory() as root, \
             patch.object(backup.sp, "Popen", return_value=Session()), \
             patch.object(backup.sp, "run", side_effect=lambda cmd, **kw: commands.append(cmd)):
            result = backup.dump_snapshot(Path(root) / "vane.dump")
        self.assertEqual(result, dict(inventory, **values))
        self.assertIn("snapshot-id", commands[0])
        self.assertEqual(len(commands), 1)

    def test_custom_postgres_service_is_one_compose_argument(self):
        self.assertEqual(backup.pg_command()[4], "postgres")
        self.assertEqual(backup.pg_command("db-custom")[4], "db-custom")
        for invalid in ("", "--help", "db extra", "db;echo"):
            with self.assertRaises(ValueError):
                backup.pg_command(invalid)

    def test_complete_data_snapshot_and_file_key_are_required(self):
        with tempfile.TemporaryDirectory() as root:
            with self.assertRaisesRegex(ValueError, "snapshot is required"):
                backup.create(Path(root))
            for length in (0, 16, 31, 33):
                with self.assertRaisesRegex(ValueError, "master.key"):
                    backup.require_master_key([{"path": "master.key", "kind": "file", "size": str(length)}])

    def test_old_backup_formats_fail_before_docker_or_key_access(self):
        with tempfile.TemporaryDirectory() as root:
            bundle = Path(root)
            (bundle / "vane.dump").write_bytes(b"fixture")
            for version in (1, 2):
                (bundle / "manifest.json").write_text(json.dumps({
                    "format": version, "dump_sha256": backup.checksum(bundle / "vane.dump")
                }))
                with patch.object(backup.sp, "check_output") as docker:
                    with self.assertRaisesRegex(ValueError, "format"):
                        backup.drill(bundle, "fixture-image")
                    docker.assert_not_called()


if __name__ == "__main__":
    unittest.main()
