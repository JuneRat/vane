"""Exercise the installer in a disposable directory without changing host owners."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

INSTALLER = Path(__file__).resolve().parents[1] / "fnos" / "init.sh"


class FreshInstallTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        shutil.copyfile(INSTALLER, self.root / "init.sh")
        for command, script in {
            "uname": 'case "$1" in -s) echo Linux;; -m) echo x86_64;; esac',
            "id": "echo 0",
            "chown": 'test "$*" = "10001 media media/Movies media/TV"',
        }.items():
            path = self.root / command
            path.write_text("#!/bin/sh\n" + script + "\n")
            path.chmod(0o700)

    def install(self, ip="192.168.1.10"):
        return subprocess.run(["sh", "init.sh", ip], cwd=self.root, capture_output=True,
                              env=dict(os.environ, PATH=str(self.root) + ":" + os.environ["PATH"]))

    def test_fresh_install_and_repeat(self):
        result = self.install()
        self.assertEqual(result.returncode, 0)
        env = self.root / ".env"
        original = env.read_text()
        values = dict(line.split("=", 1) for line in original.splitlines())
        self.assertRegex(values["COMPOSE_PROJECT_NAME"], r"^vane-[a-f0-9]{16}$")
        self.assertEqual(env.stat().st_mode & 0o777, 0o600)
        self.assertTrue((self.root / "media/Movies").is_dir())
        self.assertTrue((self.root / "media/TV").is_dir())
        self.assertNotEqual(self.install().returncode, 0)
        self.assertTrue(env.read_text() == original)

    def test_refuse_existing_media_and_non_private_addresses(self):
        for ip in ("0.0.0.0", "127.0.0.1", "172.32.0.1", "10.010.0.1", "192.168.1.256"):
            self.assertNotEqual(self.install(ip).returncode, 0)
        media = self.root / "media"
        media.mkdir()
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse((self.root / ".env").exists())
        self.assertEqual(list(media.iterdir()), [])
