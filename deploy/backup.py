#!/usr/bin/env python3
"""Back up a running Vane Compose deployment and rehearse recovery in isolation."""
import argparse
import datetime
import getpass
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time

# Use the live container's POSTGRES_* settings, including custom user/database.
PG = ["docker", "compose", "exec", "-T", "postgres", "sh", "-ec",
      'export PGUSER="$POSTGRES_USER" PGDATABASE="$POSTGRES_DB"; exec "$@"', "sh"]
VANE = ["docker", "compose", "exec", "-T", "vane"]
PSQL = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"]
INVENTORY = """
SELECT jsonb_build_object(
  'migrations', (SELECT jsonb_object_agg(version, CASE WHEN success THEN encode(checksum,'hex') END)
                 FROM public._sqlx_migrations),
  'accounts', (SELECT count(*) FROM public.accounts),
  'media_servers', (SELECT count(*) FROM public.media_servers),
  'sync_tasks', (SELECT count(*) FROM public.sync_tasks),
  'account_event_sources', (SELECT count(*) FROM public.account_event_sources),
  'task_event_jobs', (SELECT count(*) FROM public.task_event_jobs),
  'task_prewarm', (SELECT count(*) FROM public.task_prewarm),
  'deletions_by_resolution', (SELECT jsonb_object_agg(resolution, n) FROM
      (SELECT resolution, count(*) AS n FROM public.pending_deletes GROUP BY resolution) AS d))
"""
LIBRARY_INVENTORY = "SELECT jsonb_build_object('library_clients',(SELECT count(*) FROM library_clients),'library_requests',(SELECT count(*) FROM library_requests))"
OBSERVATION_INVENTORY = "SELECT jsonb_build_object('library_observations',(SELECT count(*) FROM library_observations),'library_observation_objects',(SELECT count(*) FROM library_observation_objects),'library_coverage',(SELECT count(*) FROM library_coverage),'library_missing',(SELECT count(*) FROM library_missing))"
PROXY_INVENTORY = "SELECT jsonb_build_object('proxy_grants',(SELECT count(*) FROM proxy_grants),'proxy_grant_servers',(SELECT count(*) FROM proxy_grant_servers))"
RECOVERY_INVENTORY = "SELECT jsonb_build_object('state',COALESCE((SELECT jsonb_agg(to_jsonb(r)) FROM recovery_admission r),'[]'::jsonb),'audit_count',(SELECT count(*) FROM recovery_admission_audit))"
CRON_INVENTORY = "SELECT count(*) FROM library_cron_cursors"
EVENT_REQUEST_INVENTORY = "SELECT jsonb_build_object('requests',(SELECT count(*) FROM library_requests WHERE source='event_batch'),'claims',(SELECT count(*) FROM task_event_jobs WHERE library_request_id IS NOT NULL))"
RETRY_INVENTORY = "SELECT count(*) FROM library_request_retries"
LOCAL_INTENT_INVENTORY = "SELECT count(*) FROM library_intent_dispositions"
CREDENTIAL_AUTH_INVENTORY = "SELECT count(*) FROM credential_recovery_authorizations"
CREDENTIAL_DISPOSITION_INVENTORY = "SELECT jsonb_build_object('preparations',(SELECT count(*) FROM credential_recovery_preparations),'archive_attempts',(SELECT count(*) FROM credential_recovery_archive_attempts),'completions',(SELECT count(*) FROM credential_recovery_completions))"
KEY_FILES = {"file": ("master.key", 32), "passphrase": ("master.salt", 16)}
IDENTITIES_INVENTORY = "SELECT count(*) FROM public.account_115_identities"
SETTINGS_INVENTORY = "SELECT COALESCE(jsonb_object_agg(key, value), '{}'::jsonb) FROM public.application_settings"
ORGANIZER_TABLES = (
    (19, "organizer_rules"), (19, "organizer_runs"),
    (20, "organizer_executions"),
    (21, "organizer_execution_checkpoints"), (21, "organizer_execution_controls"),
    (22, "organizer_sync_completions"), (22, "organizer_sync_requests"),
    (24, "organizer_task_claims"), (24, "organizer_claim_scopes"),
    (26, "organizer_execution_dispositions"),
)


def organizer_inventory_sql(migrations):
    # Identifiers are fixed here, never taken from a backup manifest or user input.
    fields = [f"'{table}', (SELECT count(*) FROM public.{table})"
              for version, table in ORGANIZER_TABLES if str(version) in migrations]
    return "SELECT jsonb_build_object(" + ", ".join(fields) + ")"


def checksum(path):
    digest = hashlib.sha256()
    with path.open("rb") as archive:
        for block in iter(lambda: archive.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def dump_snapshot(archive):
    # Keep the exporting session open until pg_dump has finished using its snapshot.
    with sp.Popen(PG + PSQL, stdin=sp.PIPE, stdout=sp.PIPE, text=True) as session:
        try:
            session.stdin.write("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n"
                                "SELECT pg_export_snapshot();\n" + INVENTORY + ";\n")
            session.stdin.flush()
            snapshot = session.stdout.readline().strip()
            inventory = json.loads(session.stdout.readline())
            if not inventory["migrations"] or None in inventory["migrations"].values():
                raise ValueError("missing or unsuccessful Vane migrations")
            if "15" in inventory["migrations"]:
                session.stdin.write(SETTINGS_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["application_settings"] = json.loads(session.stdout.readline())
            if "16" in inventory["migrations"]:
                session.stdin.write(IDENTITIES_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["account_115_identities"] = int(session.stdout.readline())
            if "19" in inventory["migrations"]:
                session.stdin.write(organizer_inventory_sql(inventory["migrations"]) + ";\n")
                session.stdin.flush()
                inventory["organizer"] = json.loads(session.stdout.readline())
            if "23" in inventory["migrations"]:
                session.stdin.write(LIBRARY_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["library"] = json.loads(session.stdout.readline())
            if "24" in inventory["migrations"]:
                session.stdin.write(PROXY_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["proxy"] = json.loads(session.stdout.readline())
            if "25" in inventory["migrations"]:
                session.stdin.write(OBSERVATION_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["observations"] = json.loads(session.stdout.readline())
            if "28" in inventory["migrations"]:
                session.stdin.write(RECOVERY_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["recovery"] = json.loads(session.stdout.readline())
            if "31" in inventory["migrations"]:
                session.stdin.write(CRON_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["cron_cursors"] = int(session.stdout.readline())
            if "32" in inventory["migrations"]:
                session.stdin.write(EVENT_REQUEST_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["event_requests"] = json.loads(session.stdout.readline())
            if "34" in inventory["migrations"]:
                session.stdin.write(RETRY_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["library_retries"] = int(session.stdout.readline())
            if "35" in inventory["migrations"]:
                session.stdin.write(LOCAL_INTENT_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["local_intent_dispositions"] = int(session.stdout.readline())
            if "36" in inventory["migrations"]:
                session.stdin.write(CREDENTIAL_AUTH_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["credential_authorizations"] = int(session.stdout.readline())
            if "37" in inventory["migrations"]:
                session.stdin.write(CREDENTIAL_DISPOSITION_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["credential_dispositions"] = json.loads(session.stdout.readline())
            with archive.open("xb") as out:
                sp.run(PG + ["pg_dump", "-Fc", "--snapshot", snapshot], stdout=out, check=True)
        finally:
            # EOF also rolls back the read-only transaction on every failure path.
            session.stdin.close()
        if session.wait() != 0:
            raise ValueError("source database snapshot failed")
    return inventory


def create(parent):
    parent.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    bundle = Path(tempfile.mkdtemp(prefix=f"vane-backup-{stamp}-", dir=parent))
    try:
        keys = bundle / "keys"
        keys.mkdir()
        mode = sp.check_output(VANE + ["sh", "-ec", """
            case "${VANE_MASTER_KEY:-}" in
                '') echo file ;; hex:*|base64:*) echo env ;; *) echo passphrase ;;
            esac"""], text=True).strip()
        if mode != "env":
            name, length = KEY_FILES[mode]
            with (keys / name).open("xb") as out:
                sp.run(VANE + ["sh", "-ec", 'cat "$VANE_DATA_DIR/$1"', "sh", name],
                       check=True, stdout=out)
            if (keys / name).stat().st_size != length:
                raise ValueError(f"invalid {name} length")
        archive = bundle / "vane.dump"
        inventory = dump_snapshot(archive)
        manifest = {"format": 1, "key_mode": mode, "inventory": inventory,
                    "recovery_preparation_required": True,
                    "dump_sha256": checksum(archive)}
        # A manifest is the completion marker; readers cannot consume a partial backup.
        pending = bundle / "manifest.tmp"
        pending.write_text(json.dumps(manifest, indent=2) + "\n")
        pending.rename(bundle / "manifest.json")
    except BaseException:
        shutil.rmtree(bundle)
        raise
    if mode != "file":
        print("Keep the original VANE_MASTER_KEY separately for recovery.", file=sys.stderr)
    print(bundle)


def recovery_env(mode, keys):
    env = os.environ.copy()
    if mode == "file":
        env.pop("VANE_MASTER_KEY", None)
    elif mode in ("env", "passphrase"):
        spec = env.get("VANE_MASTER_KEY")
        if not spec and sys.stdin.isatty():
            spec = getpass.getpass("Original VANE_MASTER_KEY: ")
        if not spec or spec.startswith(("hex:", "base64:")) != (mode == "env"):
            raise ValueError("supply the original VANE_MASTER_KEY matching the backup mode")
        env["VANE_MASTER_KEY"] = spec
    else:
        raise ValueError("unknown key mode")
    if mode in KEY_FILES:
        name, length = KEY_FILES[mode]
        if (keys / name).stat().st_size != length:
            raise ValueError(f"invalid {name} length")
    return env


def drill(bundle, image):
    manifest = json.loads((bundle / "manifest.json").read_text())
    archive = bundle / "vane.dump"
    if manifest["format"] != 1 or checksum(archive) != manifest["dump_sha256"]:
        raise ValueError("backup format or archive checksum mismatch")
    keys = (bundle / "keys").resolve(strict=True)
    env = recovery_env(manifest["key_mode"], keys)
    # Fresh anonymous volume, no published ports, no external route or production mounts.
    pg = sp.check_output(["docker", "create", "--network", "none", "--log-driver", "none",
                          "-e", "POSTGRES_HOST_AUTH_METHOD=trust", "postgres:18-alpine"],
                         text=True).strip()
    try:
        sp.run(["docker", "start", pg], stdout=sp.DEVNULL, check=True)
        db = ["docker", "exec", "-i", pg]
        for _ in range(60):
            if sp.run(db + ["pg_isready", "-qh", "127.0.0.1", "-U", "postgres"]).returncode == 0:
                break
            time.sleep(1)
        else:
            raise ValueError("isolated PostgreSQL did not become ready")
        with archive.open("rb") as src:
            # COPY diagnostics can include row contents. Keep them out of drill logs.
            result = sp.run(db + ["pg_restore", "--single-transaction", "--no-owner", "--no-acl",
                                  "-U", "postgres", "-d", "postgres"], stdin=src, stderr=sp.DEVNULL)
        if result.returncode:
            raise ValueError("pg_restore failed in the isolated database")
        restored = json.loads(sp.check_output(db + PSQL + ["-U", "postgres", "-c", INVENTORY]))
        if "application_settings" in manifest["inventory"]:
            restored["application_settings"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", SETTINGS_INVENTORY]))
        if "account_115_identities" in manifest["inventory"]:
            restored["account_115_identities"] = int(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", IDENTITIES_INVENTORY]))
        if "organizer" in manifest["inventory"]:
            restored["organizer"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c",
                             organizer_inventory_sql(restored["migrations"])]))
        if "library" in manifest["inventory"]:
            restored["library"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", LIBRARY_INVENTORY]))
        if "proxy" in manifest["inventory"]:
            restored["proxy"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", PROXY_INVENTORY]))
        if "observations" in manifest["inventory"]:
            restored["observations"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", OBSERVATION_INVENTORY]))
        if "recovery" in manifest["inventory"]:
            restored["recovery"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", RECOVERY_INVENTORY]))
        if "event_requests" in manifest["inventory"]:
            restored["event_requests"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", EVENT_REQUEST_INVENTORY]))
        if "cron_cursors" in manifest["inventory"]:
            restored["cron_cursors"] = int(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", CRON_INVENTORY]))
        if "library_retries" in manifest["inventory"]:
            restored["library_retries"] = int(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", RETRY_INVENTORY]))
        if "local_intent_dispositions" in manifest["inventory"]:
            restored["local_intent_dispositions"] = int(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", LOCAL_INTENT_INVENTORY]))
        if "credential_authorizations" in manifest["inventory"]:
            restored["credential_authorizations"] = int(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", CREDENTIAL_AUTH_INVENTORY]))
        # Inspect the restored migration, even if a manifest omitted these counts.
        if "37" in restored["migrations"]:
            restored["credential_dispositions"] = json.loads(sp.check_output(
                db + PSQL + ["-U", "postgres", "-c", CREDENTIAL_DISPOSITION_INVENTORY]))
        if restored != manifest["inventory"]:
            raise ValueError("restored migrations or record counts differ from the backup snapshot")
        if any(restored.get("credential_dispositions", {}).values()):
            raise ValueError("credential recovery references require a paired data snapshot and file verification")
        sp.run(["docker", "run", "--rm", "--no-healthcheck", "--network", f"container:{pg}",
                "--user", f"{os.getuid()}:{os.getgid()}", "-v", f"{keys}:/data:ro",
                "-e", "VANE_DATABASE_URL=postgres://postgres@127.0.0.1/postgres",
                "-e", "VANE_DATA_DIR=/data", "-e", "VANE_MASTER_KEY",
                image, "verify-restore"], env=env, check=True)
        print(f"Restore verified: migrations {', '.join(sorted(restored['migrations'], key=int))}, "
              f"{restored['sync_tasks']} tasks, {restored['account_event_sources']} event sources, "
              f"{restored['task_event_jobs']} event jobs, {restored['task_prewarm']} prewarm records, "
              f"deletion records {restored['deletions_by_resolution'] or {}}")
    finally:
        sp.run(["docker", "rm", "-fv", pg], stdout=sp.DEVNULL, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("create", help="create a private backup directory").add_argument("parent", type=Path)
    restore = commands.add_parser("drill", help="verify a backup in a disposable PostgreSQL 18 instance")
    restore.add_argument("bundle", type=Path)
    restore.add_argument("--image", default="vane:local", help="Vane image containing verify-restore")
    args = parser.parse_args()
    os.umask(0o077)
    if args.command == "create":
        create(args.parent)
    else:
        drill(args.bundle, args.image)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        main()
    except (OSError, ValueError, KeyError, sp.CalledProcessError) as e:
        sys.exit(f"Backup operation failed: {e}")
