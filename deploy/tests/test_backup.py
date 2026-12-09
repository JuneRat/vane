"""Snapshot inventory compatibility without Docker or production credentials."""
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("vane_backup", Path(__file__).parents[1] / "backup.py")
backup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(backup)


class BackupIdentityInventory(unittest.TestCase):
    def test_snapshot_reads_identity_count_only_when_migration_exists(self):
        for version in (14, 15, 16, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34):
            with self.subTest(version=version), tempfile.TemporaryDirectory() as root:
                inventory = {"migrations": {str(v): "checksum" for v in range(1, version + 1)}}
                lines = ["snapshot-id", json.dumps(inventory)]
                if version >= 15:
                    lines.append('{"open115_app_id":"18446744073709551615"}')
                if version >= 16:
                    lines.append("7")
                organizer = {table: index + 1 for index, (required, table)
                             in enumerate(backup.ORGANIZER_TABLES) if version >= required}
                if version >= 19:
                    lines.append(json.dumps(organizer))
                library = {"library_clients": 2, "library_requests": 4}
                if version >= 23:
                    lines.append(json.dumps(library))
                proxy = {"proxy_grants": 2, "proxy_grant_servers": 3}
                if version >= 24:
                    lines.append(json.dumps(proxy))
                observations = {"library_observations": 2, "library_observation_objects": 12, "library_coverage": 3, "library_missing": 1}
                if version >= 25:
                    lines.append(json.dumps(observations))
                recovery = {"state": [{"held": True, "epoch": "fixture"}], "audit_count": 3}
                if version >= 28:
                    lines.append(json.dumps(recovery))
                if version >= 31:
                    lines.append("2")
                if version >= 32:
                    lines.append('{"requests":2,"claims":4}')
                if version >= 34:
                    lines.append("3")
                stdin = io.StringIO()
                with patch.object(backup.sp, "Popen") as popen, patch.object(backup.sp, "run") as run:
                    session = popen.return_value.__enter__.return_value
                    session.stdin = stdin
                    session.stdout = io.StringIO("\n".join(lines) + "\n")
                    session.wait.return_value = 0
                    observed = []
                    run.side_effect = lambda *args, **kwargs: observed.append(stdin.getvalue())
                    result = backup.dump_snapshot(Path(root) / "vane.dump")
                    self.assertEqual(result.get("account_115_identities"), 7 if version >= 16 else None)
                    self.assertEqual(backup.IDENTITIES_INVENTORY in observed[0], version >= 16)
                    self.assertEqual(result.get("organizer"), organizer if version >= 19 else None)
                    self.assertEqual(result.get("library"), library if version >= 23 else None)
                    self.assertEqual(backup.LIBRARY_INVENTORY in observed[0], version >= 23)
                    self.assertEqual(result.get("proxy"), proxy if version >= 24 else None)
                    self.assertEqual(backup.PROXY_INVENTORY in observed[0], version >= 24)
                    self.assertEqual(result.get("observations"), observations if version >= 25 else None)
                    self.assertEqual(backup.OBSERVATION_INVENTORY in observed[0], version >= 25)
                    self.assertEqual(result.get("recovery"), recovery if version >= 28 else None)
                    self.assertEqual(backup.RECOVERY_INVENTORY in observed[0], version >= 28)
                    self.assertEqual(result.get("cron_cursors"), 2 if version >= 31 else None)
                    self.assertEqual(backup.CRON_INVENTORY in observed[0], version >= 31)
                    self.assertEqual(result.get("event_requests"), {"requests":2,"claims":4} if version >= 32 else None)
                    self.assertEqual(backup.EVENT_REQUEST_INVENTORY in observed[0], version >= 32)
                    self.assertEqual(result.get("library_retries"), 3 if version >= 34 else None)
                    self.assertEqual(backup.RETRY_INVENTORY in observed[0], version >= 34)
                    for required, table in backup.ORGANIZER_TABLES:
                        self.assertEqual(f"FROM public.{table}" in observed[0], version >= required)
                    self.assertIn("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", observed[0])
                    self.assertIn("snapshot-id", run.call_args.args[0])
                    self.assertTrue(stdin.closed)


if __name__ == "__main__":
    unittest.main()
