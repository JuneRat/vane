"""Actual Docker/PG adapter for the ignored paired backup integration test.

Only UUID test databases are accepted. No Docker or backup operation is mocked.
"""
import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).parents[1]))
import backup


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("create", "restore", "prepare", "verify", "snapshot-media", "restore-media"))
    parser.add_argument("--container", required=True)
    parser.add_argument("--database", required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--source", type=Path)
    parser.add_argument("--bundle", type=Path)
    parser.add_argument("--key-mode", choices=("file", "env", "passphrase"))
    parser.add_argument("--restore-id")
    args = parser.parse_args()
    if not re.fullmatch(r"vane_(event|paired)_[a-f0-9]{32}", args.database):
        raise ValueError("only an explicit UUID test database is accepted")
    os.umask(0o077)
    backup.PG = ["docker", "exec", "-i", "-e", "PGUSER=vane_fixture", "-e",
                 "PGDATABASE=" + args.database, args.container]
    if args.operation == "snapshot-media":
        if args.source is None or args.source.resolve() != (args.work / "media").resolve():
            raise ValueError("only the fixed test media root can be snapshotted")
        with backup.Snapshot(args.source) as source:
            source.copy(args.work / "media-snapshot")
            source.inspect()
    elif args.operation == "restore-media":
        with backup.Snapshot(args.work / "media-snapshot") as source:
            source.copy(args.work / "media")
            source.inspect()
    elif args.operation == "create":
        frozen = args.work / "snapshot"
        with backup.Snapshot(args.source) as source:
            source.copy(frozen)
            capture = io.StringIO()
            with contextlib.redirect_stdout(capture):
                backup.create(args.work / "backups", frozen, args.key_mode)
            bundle = Path(capture.getvalue().strip())
            backup.drill(bundle, args.image)
            source.inspect()
        (args.work / "report.json").write_text(json.dumps({"bundle": str(bundle)}))
    elif args.operation == "restore":
        with backup.Snapshot(args.bundle / "data") as source:
            source.copy(args.work / "restored-data")
        with (args.bundle / "vane.dump").open("rb") as archive:
            subprocess.run(backup.PG + ["pg_restore", "--single-transaction", "--no-owner", "--no-acl", "-d", args.database],
                           stdin=archive, stderr=subprocess.DEVNULL, check=True)
    else:
        command = ["docker", "run", "--rm", "--no-healthcheck", "--network", "container:" + args.container,
                   "--user", f"{os.getuid()}:{os.getgid()}", "-e",
                   "VANE_DATABASE_URL=postgres://vane_fixture@127.0.0.1/" + args.database]
        if args.operation == "verify":
            command += ["-v", str(args.work / "restored-data") + ":/data:ro",
                        "-e", "VANE_DATA_DIR=/data", "-e", "VANE_MASTER_KEY", args.image, "verify-restore"]
        else:
            command += [args.image, "prepare-recovery", "--restore-id", args.restore_id]
        subprocess.run(command, check=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Paired fixture operation failed: {error}")
