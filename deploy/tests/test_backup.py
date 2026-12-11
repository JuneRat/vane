"""Snapshot inventory compatibility without Docker or production credentials."""
import importlib.util
import io
import json
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("vane_backup", Path(__file__).parents[1] / "backup.py")
backup = importlib.util.module_from_spec(spec)
with patch.object(sys, "path", [str(Path(__file__).parents[1]), *sys.path]):
    spec.loader.exec_module(backup)


class BackupIdentityInventory(unittest.TestCase):
    def test_drill_requires_the_same_recovery_audit_counts_before_key_verification(self):
        for inventory_key, query, version in (("local_intent_dispositions", backup.LOCAL_INTENT_INVENTORY, "35"),
                                               ("credential_authorizations", backup.CREDENTIAL_AUTH_INVENTORY, "36")):
            for count in (5, 4):
                with self.subTest(inventory=inventory_key, restored_count=count), tempfile.TemporaryDirectory() as root:
                    bundle = Path(root)
                    (bundle / "keys").mkdir()
                    archive = bundle / "vane.dump"
                    archive.write_bytes(b"isolated fixture archive")
                    inventory = {"migrations": {version: "fixture"}, "sync_tasks": 0,
                                 "account_event_sources": 0, "task_event_jobs": 0,
                                 "task_prewarm": 0, "deletions_by_resolution": {},
                                 inventory_key: 5}
                    (bundle / "manifest.json").write_text(json.dumps({
                        "format": 1, "key_mode": "env", "dump_sha256": backup.checksum(archive),
                        "inventory": inventory}))
                    queries, commands = [], []

                    def output(command, **kwargs):
                        if command[:2] == ["docker", "create"]:
                            return "isolated-fixture"
                        queries.append(command[-1])
                        if command[-1] == backup.INVENTORY:
                            return json.dumps({k: v for k, v in inventory.items()
                                               if k != inventory_key})
                        self.assertEqual(command[-1], query)
                        return str(count)

                    def run(command, **kwargs):
                        commands.append(command)
                        return subprocess.CompletedProcess(command, 0)

                    with patch.object(backup, "recovery_env", return_value={}), \
                            patch.object(backup.sp, "check_output", side_effect=output), \
                            patch.object(backup.sp, "run", side_effect=run):
                        if count == 5:
                            backup.drill(bundle, "fixture-image")
                        else:
                            with self.assertRaisesRegex(ValueError, "record counts differ"):
                                backup.drill(bundle, "fixture-image")
                    self.assertIn(query, queries)
                    self.assertEqual(sum("verify-restore" in c for c in commands), int(count == 5))
                    self.assertEqual(commands[-1], ["docker", "rm", "-fv", "isolated-fixture"])
    def test_snapshot_reads_identity_count_only_when_migration_exists(self):
        for version in (14, 15, 16, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40):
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
                subtrees = {"reviews": 3, "members": 9}
                if version >= 39:
                    lines.append("5")
                if version >= 40:
                    lines.append("6")
                if version >= 38:
                    lines.append(json.dumps(subtrees))
                recovery = {"state": [{"held": True, "epoch": "fixture"}], "audit_count": 3}
                if version >= 28:
                    lines.append(json.dumps(recovery))
                if version >= 31:
                    lines.append("2")
                if version >= 32:
                    lines.append('{"requests":2,"claims":4}')
                if version >= 34:
                    lines.append("3")
                if version >= 35:
                    lines.append("5")
                if version >= 36:
                    lines.append("7")
                copies = {"preparations": 2, "archive_attempts": 3, "completions": 1}
                if version >= 37:
                    lines.append(json.dumps(copies))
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
                    self.assertEqual(result.get("cleanup_observations"), 5 if version >= 39 else None)
                    self.assertEqual(backup.CLEANUP_INVENTORY in observed[0], version >= 39)
                    self.assertEqual(result.get("media_refresh_intents"), 6 if version >= 40 else None)
                    self.assertEqual(backup.MEDIA_REFRESH_INVENTORY in observed[0], version >= 40)
                    self.assertEqual(result.get("subtrees"), subtrees if version >= 38 else None)
                    self.assertEqual(backup.SUBTREE_INVENTORY in observed[0], version >= 38)
                    self.assertEqual(result.get("recovery"), recovery if version >= 28 else None)
                    self.assertEqual(backup.RECOVERY_INVENTORY in observed[0], version >= 28)
                    self.assertEqual(result.get("cron_cursors"), 2 if version >= 31 else None)
                    self.assertEqual(backup.CRON_INVENTORY in observed[0], version >= 31)
                    self.assertEqual(result.get("event_requests"), {"requests":2,"claims":4} if version >= 32 else None)
                    self.assertEqual(backup.EVENT_REQUEST_INVENTORY in observed[0], version >= 32)
                    self.assertEqual(result.get("library_retries"), 3 if version >= 34 else None)
                    self.assertEqual(backup.RETRY_INVENTORY in observed[0], version >= 34)
                    self.assertEqual(result.get("local_intent_dispositions"), 5 if version >= 35 else None)
                    self.assertEqual(backup.LOCAL_INTENT_INVENTORY in observed[0], version >= 35)
                    self.assertEqual(result.get("credential_authorizations"), 7 if version >= 36 else None)
                    self.assertEqual(backup.CREDENTIAL_AUTH_INVENTORY in observed[0], version >= 36)
                    self.assertEqual(result.get("credential_dispositions"), copies if version >= 37 else None)
                    self.assertEqual(backup.CREDENTIAL_DISPOSITION_INVENTORY in observed[0], version >= 37)
                    for required, table in backup.ORGANIZER_TABLES:
                        self.assertEqual(f"FROM public.{table}" in observed[0], version >= required)
                    self.assertIn("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", observed[0])
                    self.assertIn("snapshot-id", run.call_args.args[0])
                    self.assertTrue(stdin.closed)

    def test_restored_subtree_inventory_cannot_be_omitted_or_mismatched(self):
        for saved in (None, {"reviews": 2, "members": 8}, {"reviews": 2, "members": 9}):
            with self.subTest(saved=saved), tempfile.TemporaryDirectory() as root:
                bundle = Path(root)
                (bundle / "keys").mkdir()
                archive = bundle / "vane.dump"
                archive.write_bytes(b"isolated fixture archive")
                base = {"migrations": {"38": "fixture"}, "sync_tasks": 0,
                        "account_event_sources": 0, "task_event_jobs": 0,
                        "task_prewarm": 0, "deletions_by_resolution": {}}
                inventory = dict(base)
                if saved is not None:
                    inventory["subtrees"] = saved
                (bundle / "manifest.json").write_text(json.dumps({
                    "format": 1, "key_mode": "env", "dump_sha256": backup.checksum(archive),
                    "inventory": inventory}))
                commands, queries = [], []
                def output(command, **kwargs):
                    if command[:2] == ["docker", "create"]:
                        return "isolated-fixture"
                    queries.append(command[-1])
                    if command[-1] == backup.INVENTORY:
                        return json.dumps(base)
                    self.assertEqual(command[-1], backup.SUBTREE_INVENTORY)
                    return json.dumps({"reviews": 2, "members": 9})
                def run(command, **kwargs):
                    commands.append(command)
                    return subprocess.CompletedProcess(command, 0)
                with patch.object(backup, "recovery_env", return_value={}), \
                        patch.object(backup.sp, "check_output", side_effect=output), \
                        patch.object(backup.sp, "run", side_effect=run):
                    if saved == {"reviews": 2, "members": 9}:
                        backup.drill(bundle, "fixture-image")
                    else:
                        with self.assertRaisesRegex(ValueError, "record counts differ"):
                            backup.drill(bundle, "fixture-image")
                self.assertIn(backup.SUBTREE_INVENTORY, queries)
                self.assertEqual(sum("verify-restore" in c for c in commands), int(saved == {"reviews": 2, "members": 9}))
                self.assertEqual(commands[-1], ["docker", "rm", "-fv", "isolated-fixture"])

    def test_restored_cleanup_inventory_cannot_be_omitted_or_mismatched(self):
        for saved in (None, 4, 5):
            with self.subTest(saved=saved), tempfile.TemporaryDirectory() as root:
                bundle = Path(root)
                (bundle / "keys").mkdir()
                archive = bundle / "vane.dump"
                archive.write_bytes(b"isolated fixture archive")
                base = {"migrations": {"39": "fixture"}, "sync_tasks": 0,
                        "account_event_sources": 0, "task_event_jobs": 0,
                        "task_prewarm": 0, "deletions_by_resolution": {}}
                inventory = dict(base)
                if saved is not None:
                    inventory["cleanup_observations"] = saved
                (bundle / "manifest.json").write_text(json.dumps({
                    "format": 1, "key_mode": "env", "dump_sha256": backup.checksum(archive),
                    "inventory": inventory}))
                commands, queries = [], []
                def output(command, **kwargs):
                    if command[:2] == ["docker", "create"]:
                        return "isolated-fixture"
                    queries.append(command[-1])
                    if command[-1] == backup.INVENTORY:
                        return json.dumps(base)
                    self.assertEqual(command[-1], backup.CLEANUP_INVENTORY)
                    return "5"
                def run(command, **kwargs):
                    commands.append(command)
                    return subprocess.CompletedProcess(command, 0)
                with patch.object(backup, "recovery_env", return_value={}), \
                        patch.object(backup.sp, "check_output", side_effect=output), \
                        patch.object(backup.sp, "run", side_effect=run):
                    if saved == 5:
                        backup.drill(bundle, "fixture-image")
                    else:
                        with self.assertRaisesRegex(ValueError, "record counts differ"):
                            backup.drill(bundle, "fixture-image")
                self.assertIn(backup.CLEANUP_INVENTORY, queries)
                self.assertEqual(sum("verify-restore" in c for c in commands), int(saved == 5))
                self.assertEqual(commands[-1], ["docker", "rm", "-fv", "isolated-fixture"])

    def test_copy_references_cannot_pass_key_only_drill_or_omitted_inventory(self):
        for references, omitted, mismatch in ((0, False, False), (1, False, False),
                                              (0, True, False), (1, False, True)):
            with self.subTest(references=references, omitted=omitted, mismatch=mismatch), tempfile.TemporaryDirectory() as root:
                bundle = Path(root)
                (bundle / "keys").mkdir()
                archive = bundle / "vane.dump"
                archive.write_bytes(b"isolated fixture archive")
                base = {"migrations": {"37": "fixture"}, "sync_tasks": 0,
                        "account_event_sources": 0, "task_event_jobs": 0,
                        "task_prewarm": 0, "deletions_by_resolution": {}}
                copies = {"preparations": references, "archive_attempts": references, "completions": 0}
                inventory = dict(base)
                if not omitted:
                    inventory["credential_dispositions"] = dict(copies, preparations=references + int(mismatch))
                (bundle / "manifest.json").write_text(json.dumps({
                    "format": 1, "key_mode": "env", "dump_sha256": backup.checksum(archive),
                    "inventory": inventory}))
                commands = []

                def output(command, **kwargs):
                    if command[:2] == ["docker", "create"]:
                        return "isolated-fixture"
                    if command[-1] == backup.INVENTORY:
                        return json.dumps(base)
                    self.assertEqual(command[-1], backup.CREDENTIAL_DISPOSITION_INVENTORY)
                    return json.dumps(copies)

                def run(command, **kwargs):
                    commands.append(command)
                    return subprocess.CompletedProcess(command, 0)

                with patch.object(backup, "recovery_env", return_value={}), \
                        patch.object(backup.sp, "check_output", side_effect=output), \
                        patch.object(backup.sp, "run", side_effect=run):
                    if omitted or mismatch:
                        with self.assertRaisesRegex(ValueError, "record counts differ"):
                            backup.drill(bundle, "fixture-image")
                    elif references:
                        with self.assertRaisesRegex(ValueError, "paired data snapshot"):
                            backup.drill(bundle, "fixture-image")
                    else:
                        backup.drill(bundle, "fixture-image")
                self.assertEqual(sum("verify-restore" in c for c in commands), int(not references and not omitted and not mismatch))
                self.assertEqual(commands[-1], ["docker", "rm", "-fv", "isolated-fixture"])


if __name__ == "__main__":
    unittest.main()
