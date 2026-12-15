import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from deploy import nas_backup


class ColdBackup(unittest.TestCase):
    def test_reject_incomplete_corrupt_or_linked_snapshot_before_docker(self):
        image = "sha256:" + "a"*64
        with tempfile.TemporaryDirectory() as directory, patch.object(nas_backup, "docker") as docker:
            root = Path(directory)
            archive = root / "snapshot.tar"
            for case in ("incomplete", "checksum", "link", "outside"):
                with tarfile.open(archive, "w") as tar:
                    for name in ("data/master.key", "data/admin.phc", "media/Movies", "media/TV",
                                 "var/lib/postgresql/18/docker/PG_VERSION",
                                 "var/lib/postgresql/18/docker/global/pg_control"):
                        if case == "incomplete" and name == "data/admin.phc":
                            continue
                        entry = tarfile.TarInfo(name)
                        if name.startswith("media/"):
                            entry.type = tarfile.DIRTYPE
                        else:
                            entry.size = 32
                        tar.addfile(entry, io.BytesIO(b"x"*32))
                    if case in ("link", "outside"):
                        entry = tarfile.TarInfo("media/link" if case == "link" else "data/../foreign")
                        if case == "link":
                            entry.type = tarfile.SYMTYPE
                            entry.linkname = "/tmp"
                        tar.addfile(entry)
                checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
                (root / "manifest.json").write_text(json.dumps(dict(
                    format=nas_backup.FORMAT, image=image, sha256="" if case == "checksum" else checksum)))
                with self.subTest(case=case), self.assertRaises(ValueError):
                    nas_backup.restore(root, image, root / "restored")
                docker.assert_not_called()
                self.assertFalse((root / "restored").exists())
