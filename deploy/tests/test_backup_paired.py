"""Paired manifests and isolated verifier wiring, with all Docker calls mocked."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("paired_backup", Path(__file__).parents[1] / "backup.py")
backup = importlib.util.module_from_spec(spec)
with patch.object(sys, "path", [str(Path(__file__).parents[1]), *sys.path]):
    spec.loader.exec_module(backup)


class PairedBackupTests(unittest.TestCase):
    def test_duplicate_manifest_fields_are_rejected_before_docker(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            (bundle / "manifest.json").write_text('{"format":1,"format":2}')
            with patch.object(backup.sp, "check_output", side_effect=AssertionError("no Docker")):
                with self.assertRaisesRegex(ValueError, "duplicate"):
                    backup.drill(bundle, "fixture")

    def test_oversized_manifest_is_rejected_before_any_docker_command(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            (bundle / "manifest.json").write_bytes(b" " * 65)
            with patch.object(backup, "MAX_MANIFEST_BYTES", 64), patch.object(backup.sp, "check_output", side_effect=AssertionError("no Docker")):
                with self.assertRaisesRegex(ValueError, "byte budget"):
                    backup.drill(bundle, "fixture")

    def test_invalid_manifest_types_are_rejected_before_any_docker_command(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            (bundle / "vane.dump").write_bytes(b"database")
            for value in [[], None, {"format": True}, {"format": 2, "dump_sha256": backup.checksum(bundle / "vane.dump"), "key_mode": "env", "inventory": []}]:
                (bundle / "manifest.json").write_text(json.dumps(value))
                with patch.object(backup.sp, "check_output", side_effect=AssertionError("no Docker")):
                    with self.assertRaises(ValueError):
                        backup.drill(bundle, "fixture")

    def test_create_preserves_the_complete_snapshot_without_inspecting_a_live_core(self):
        for mode in ["file", "env", "passphrase"]:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                source = Path(directory) / "source"
                source.mkdir()
                (source / "token-recovery").mkdir(mode=0o700)
                for name, content in [("old.pending", b"original encrypted record"), ("partial.archive", b"original"), ("empty.archive", b"")]:
                    file = source / "token-recovery" / name
                    file.write_bytes(content)
                    file.chmod(0o600)
                if mode in backup.KEY_FILES:
                    name, length = backup.KEY_FILES[mode]
                    (source / name).write_bytes(b"k" * length)
                    (source / name).chmod(0o600)
                refs = {"preparations": [{"id": "fixture-id", "snapshot_hash": "a" * 64}], "archive_attempts": [], "completions": []}

                def dump(archive):
                    archive.write_bytes(b"fixture database snapshot")
                    return {"migrations": dict.fromkeys(backup.SCHEMA_VERSIONS, "fixture"), "credential_references": refs}

                output = io.StringIO()
                with patch.object(backup, "dump_snapshot", dump), patch.object(backup.sp, "check_output", side_effect=AssertionError("must not inspect live core")), contextlib.redirect_stdout(output):
                    backup.create(Path(directory) / "backups", source, mode)
                bundle = Path(output.getvalue().strip())
                manifest = json.loads((bundle / "manifest.json").read_text())
                self.assertEqual(manifest["format"], 3)
                self.assertEqual(manifest["key_mode"], mode)
                self.assertEqual(manifest["inventory"]["credential_references"], refs)
                with backup.Snapshot(source) as original, backup.Snapshot(bundle / "data") as copied:
                    self.assertEqual(original.inspect(), copied.inspect())
                    copied.verify(manifest["data_snapshot"]["entries"])
                self.assertFalse((bundle / "manifest.tmp").exists())

    def test_invalid_snapshot_options_fail_before_creating_any_bundle(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            parent = Path(directory) / "not-created"
            for snapshot, mode in [(source, None), (source, "bad"), (None, "file")]:
                with self.assertRaises(ValueError):
                    backup.create(parent, snapshot, mode)
                self.assertFalse(parent.exists())
            with self.assertRaisesRegex(ValueError, "outside"):
                backup.create(source / "must-not-create", source, "file")
            self.assertEqual(list(source.iterdir()), [])

    def test_drill_requires_exact_audit_references_and_snapshot_before_readonly_verification(self):
        for failure in [None, "references", "missing", "checksum", "omitted-references", "changed-after-verify"]:
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                bundle = Path(directory)
                keys = bundle / "data"
                keys.mkdir()
                file = keys / "retained"
                file.write_bytes(b"retained encrypted record")
                archive = bundle / "vane.dump"
                archive.write_bytes(b"database")
                base = {"migrations": dict.fromkeys(backup.SCHEMA_VERSIONS, "fixture"), "sync_tasks": 0, "account_event_sources": 0,
                        "task_event_jobs": 0, "task_prewarm": 0, "deletions_by_resolution": {}}
                counts = {"preparations": 1, "archive_attempts": 1, "completions": 0}
                refs = {"preparations": [{"id": "fixed-id", "snapshot_hash": "a" * 64}], "archive_attempts": [], "completions": []}
                with backup.Snapshot(keys) as snapshot:
                    entries = snapshot.inspect()
                values = {key: (0 if decode is int else {}) for key, query, decode in backup.INVENTORY_QUERIES}
                values.update(credential_dispositions=counts, credential_references=refs)
                inventory = dict(base, **values)
                if failure == "omitted-references":
                    del inventory["credential_references"]
                manifest = {"format": 3, "key_mode": "env", "inventory": inventory,
                            "dump_sha256": backup.checksum(archive), "recovery_preparation_required": True,
                            "data_snapshot": {"entries": entries}}
                (bundle / "manifest.json").write_text(json.dumps(manifest))
                if failure == "missing":
                    file.unlink()
                if failure == "checksum":
                    file.write_bytes(b"modified ciphertext")
                commands = []

                def output(command, **kwargs):
                    if command[:2] == ["docker", "create"]:
                        return "isolated-paired-fixture"
                    if command[-1] == backup.INVENTORY:
                        return json.dumps(base)
                    if command[-1] == backup.CREDENTIAL_DISPOSITION_INVENTORY:
                        return json.dumps(counts)
                    if command[-1] == backup.CREDENTIAL_REFERENCE_INVENTORY:
                        return json.dumps({**refs, "completions": [{"id": "changed"}]} if failure == "references" else refs)
                    for key, query, decode in backup.INVENTORY_QUERIES:
                        if command[-1] == query:
                            return str(values[key]) if decode is int else json.dumps(values[key])
                    raise AssertionError(command)

                def run(command, **kwargs):
                    commands.append(command)
                    if "verify-restore" in command:
                        self.assertIn(str(keys) + ":/data:ro", command)
                        self.assertEqual(command[command.index("--network") + 1], "container:isolated-paired-fixture")
                        if failure == "changed-after-verify":
                            file.write_bytes(b"changed after verifier")
                    return subprocess.CompletedProcess(command, 0)

                with patch.object(backup, "recovery_env", return_value={}), patch.object(backup.sp, "check_output", output), patch.object(backup.sp, "run", run), contextlib.redirect_stdout(io.StringIO()):
                    if failure is None:
                        backup.drill(bundle, "fixed-fixture-image")
                    else:
                        with self.assertRaises(ValueError):
                            backup.drill(bundle, "fixed-fixture-image")
                self.assertEqual(sum("verify-restore" in c for c in commands), int(failure in (None, "changed-after-verify")))
                if commands:
                    self.assertEqual(commands[-1], ["docker", "rm", "-fv", "isolated-paired-fixture"])
                if failure != "changed-after-verify" and file.exists():
                    self.assertEqual(file.read_bytes(), b"modified ciphertext" if failure == "checksum" else b"retained encrypted record")

    def test_missing_key_material_retains_partial_output_without_a_completion_marker(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "unmanaged").write_bytes(b"keep original")
            parent = Path(directory) / "backups"
            with self.assertRaisesRegex(ValueError, "required key"):
                backup.create(parent, source, "file")
            bundles = list(parent.iterdir())
            self.assertEqual(len(bundles), 1)
            self.assertFalse((bundles[0] / "manifest.json").exists())
            self.assertEqual((bundles[0] / "data" / "unmanaged").read_bytes(), b"keep original")
            self.assertEqual((source / "unmanaged").read_bytes(), b"keep original")

    def test_failed_dump_never_recursively_removes_foreign_output(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "master.key").write_bytes(b"k" * 32)
            foreign = Path(directory) / "foreign"
            foreign.write_bytes(b"keep foreign")

            def failed_dump(archive, paired=False):
                (archive.parent / "foreign-link").symlink_to(foreign)
                (archive.parent / "foreign-file").write_bytes(b"keep injected")
                raise ValueError("fixture dump failure")

            parent = Path(directory) / "backups"
            with patch.object(backup, "dump_snapshot", failed_dump):
                with self.assertRaisesRegex(ValueError, "dump failure"):
                    backup.create(parent, source, "file")
            bundle, = parent.iterdir()
            self.assertEqual(foreign.read_bytes(), b"keep foreign")
            self.assertEqual((bundle / "foreign-file").read_bytes(), b"keep injected")
            self.assertTrue((bundle / "foreign-link").is_symlink())
            self.assertFalse((bundle / "manifest.json").exists())


if __name__ == "__main__":
    unittest.main()
