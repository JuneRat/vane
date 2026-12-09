"""Fixed-fd copies preserve bytes and reject changed or unsafe snapshots."""
import importlib.util
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("backup_data", Path(__file__).parents[1] / "backup_data.py")
data = importlib.util.module_from_spec(spec)
spec.loader.exec_module(data)


class DataSnapshotTests(unittest.TestCase):
    def test_copy_preserves_complete_partial_empty_and_foreign_files_and_source_facts(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            journals = source / "token-recovery"
            journals.mkdir(mode=0o700)
            (source / "master.key").write_bytes(b"k" * 32)
            for name, value in [("account.pending", b"complete encrypted record"),
                                ("partial.archive", b"complete"), ("empty.archive", b""),
                                ("foreign.txt", b"preserve unexpected content")]:
                (journals / name).write_bytes(value)
                (journals / name).chmod(0o600)
            (source / "empty-directory").mkdir(mode=0o700)
            original = {str(p.relative_to(source)): (p.read_bytes() if p.is_file() else None, data.fact(p.stat()))
                        for p in source.rglob("*")}
            root = data.fact(source.stat())
            with data.Snapshot(source) as snapshot:
                entries = snapshot.copy(Path(directory) / "copied")
                self.assertEqual(snapshot.inspect(), entries)
            with data.Snapshot(Path(directory) / "copied") as snapshot:
                snapshot.verify(entries)
            self.assertEqual(root, data.fact(source.stat()))
            self.assertEqual(original, {str(p.relative_to(source)): (p.read_bytes() if p.is_file() else None, data.fact(p.stat())) for p in source.rglob("*")})
            self.assertTrue(any(e["kind"] == "file" and e["size"] == "0" for e in entries))
            self.assertTrue(any(e["kind"] == "directory" and e["path"] == "empty-directory" for e in entries))

    def test_links_and_special_files_are_not_read_and_external_contents_remain_unchanged(self):
        for kind in ["symlink", "hardlink", "fifo", "directory-symlink"]:
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory:
                source = Path(directory) / "source"
                source.mkdir()
                outside = Path(directory) / "outside"
                outside.write_bytes(b"foreign original")
                target = source / "entry"
                if kind == "symlink":
                    target.symlink_to(outside)
                elif kind == "directory-symlink":
                    target.symlink_to(Path(directory), target_is_directory=True)
                elif kind == "hardlink":
                    os.link(outside, target)
                else:
                    os.mkfifo(target)
                with data.Snapshot(source) as snapshot:
                    with self.assertRaisesRegex(ValueError, "link or special"):
                        snapshot.inspect()
                self.assertEqual(outside.read_bytes(), b"foreign original")

    def test_file_replacement_and_new_directory_entries_during_read_are_rejected(self):
        for change in ["replace", "append", "new-entry"]:
            with self.subTest(change=change), tempfile.TemporaryDirectory() as directory:
                source = Path(directory) / "source"
                source.mkdir()
                file = source / "pending"
                file.write_bytes(b"original bytes")
                stream = data.stream

                def race(fd, out=None):
                    result = stream(fd, out)
                    if change == "replace":
                        replacement = source / "replacement"
                        replacement.write_bytes(b"original bytes")
                        replacement.replace(file)
                    elif change == "append":
                        with file.open("ab") as changed:
                            changed.write(b"late bytes")
                    else:
                        (source / "new-entry").write_bytes(b"late entry")
                    return result

                with data.Snapshot(source) as snapshot, patch.object(data, "stream", race):
                    with self.assertRaisesRegex(ValueError, "changed"):
                        snapshot.copy(Path(directory) / "copied")

    def test_manifest_missing_extra_duplicate_or_traversing_paths_never_control_reads(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "pending").write_bytes(b"encrypted record")
            outside = Path(directory) / "outside"
            outside.write_bytes(b"unmanaged")
            with data.Snapshot(source) as snapshot:
                entries = snapshot.inspect()
                for expected in [[], entries + entries, [{**entries[0], "path": "../outside"}], [{**entries[0], "sha256": "a" * 64}], [{**entries[0], "mode": float(entries[0]["mode"])}], {"paths": entries}]:
                    with self.assertRaisesRegex(ValueError, "manifest or ciphertext"):
                        snapshot.verify(expected)
            self.assertEqual(outside.read_bytes(), b"unmanaged")

    def test_nested_destination_is_rejected_without_modifying_source(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            with data.Snapshot(source) as snapshot:
                with self.assertRaisesRegex(ValueError, "outside"):
                    snapshot.copy(source / "must-not-create")
            self.assertFalse((source / "must-not-create").exists())

    def test_changed_root_and_cancelled_copy_never_modify_original_files(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "pending").write_bytes(b"original")
            with data.Snapshot(source) as snapshot:
                with patch.object(data, "stream", side_effect=KeyboardInterrupt):
                    with self.assertRaises(KeyboardInterrupt):
                        snapshot.copy(Path(directory) / "cancelled")
                self.assertEqual((source / "pending").read_bytes(), b"original")
                source.rename(Path(directory) / "retained")
                source.mkdir()
                with self.assertRaisesRegex(ValueError, "root changed"):
                    snapshot.inspect()
            self.assertEqual((Path(directory) / "retained/pending").read_bytes(), b"original")

    def test_destination_directory_link_swap_never_creates_an_external_file(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "nested").mkdir()
            (source / "nested/pending").write_bytes(b"encrypted")
            outside = Path(directory) / "outside"
            outside.mkdir()
            destination = Path(directory) / "copied"
            mkdir = os.mkdir

            def race(name, mode=0o777, *, dir_fd=None):
                result = mkdir(name, mode=mode, dir_fd=dir_fd)
                if name == "nested":
                    os.rmdir(name, dir_fd=dir_fd)
                    os.symlink(outside, name, dir_fd=dir_fd)
                return result

            with data.Snapshot(source) as snapshot, patch.object(data.os, "mkdir", race):
                with self.assertRaises(OSError):
                    snapshot.copy(destination)
            self.assertEqual(list(outside.iterdir()), [])
            self.assertEqual((source / "nested/pending").read_bytes(), b"encrypted")

    def test_same_byte_object_replacement_between_scans_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            (source / "nested").mkdir()
            file = source / "nested/pending"
            file.write_bytes(b"encrypted")
            with data.Snapshot(source) as snapshot:
                snapshot.inspect()
                replacement = source / "nested/replacement"
                replacement.write_bytes(b"encrypted")
                replacement.replace(file)
                with self.assertRaisesRegex(ValueError, "objects changed"):
                    snapshot.inspect()

    def test_copy_cannot_mask_a_credential_file_owner_mismatch(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            source.mkdir()
            (source / "token-recovery").mkdir(mode=0o700)
            (source / "token-recovery/pending").write_bytes(b"encrypted")
            real_stat = os.stat

            def owner_mismatch(name, **kwargs):
                value = real_stat(name, **kwargs)
                if name == "pending" and kwargs.get("dir_fd") is not None:
                    fields = {key: getattr(value, key) for key in ("st_dev", "st_ino", "st_uid", "st_gid", "st_mode", "st_nlink", "st_size", "st_mtime_ns", "st_ctime_ns")}
                    fields["st_uid"] += 1
                    return SimpleNamespace(**fields)
                return value

            with data.Snapshot(source) as snapshot, patch.object(data.os, "stat", owner_mismatch):
                with self.assertRaisesRegex(ValueError, "owner differs"):
                    snapshot.copy(Path(directory) / "copied")
            self.assertEqual((source / "token-recovery/pending").read_bytes(), b"encrypted")


if __name__ == "__main__":
    unittest.main()
