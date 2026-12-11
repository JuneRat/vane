#!/usr/bin/env python3
"""Back up a running Vane Compose deployment and rehearse recovery in isolation."""
import argparse
import datetime
import getpass
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
import tempfile
import time
from contextlib import ExitStack

from backup_data import Snapshot, same_json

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
CLEANUP_INVENTORY = "SELECT count(*) FROM library_cleanup_observations"
MEDIA_REFRESH_INVENTORY = "SELECT count(*) FROM media_refresh_intents"
OBSERVATION_INVENTORY = "SELECT jsonb_build_object('library_observations',(SELECT count(*) FROM library_observations),'library_observation_objects',(SELECT count(*) FROM library_observation_objects),'library_coverage',(SELECT count(*) FROM library_coverage),'library_missing',(SELECT count(*) FROM library_missing))"
SUBTREE_INVENTORY = "SELECT jsonb_build_object('reviews',(SELECT count(*) FROM library_subtree_reviews),'members',(SELECT count(*) FROM library_subtree_members))"
PROXY_INVENTORY = "SELECT jsonb_build_object('proxy_grants',(SELECT count(*) FROM proxy_grants),'proxy_grant_servers',(SELECT count(*) FROM proxy_grant_servers))"
RECOVERY_INVENTORY = "SELECT jsonb_build_object('state',COALESCE((SELECT jsonb_agg(to_jsonb(r)) FROM recovery_admission r),'[]'::jsonb),'audit_count',(SELECT count(*) FROM recovery_admission_audit))"
CRON_INVENTORY = "SELECT count(*) FROM library_cron_cursors"
EVENT_REQUEST_INVENTORY = "SELECT jsonb_build_object('requests',(SELECT count(*) FROM library_requests WHERE source='event_batch'),'claims',(SELECT count(*) FROM task_event_jobs WHERE library_request_id IS NOT NULL))"
RETRY_INVENTORY = "SELECT count(*) FROM library_request_retries"
LOCAL_INTENT_INVENTORY = "SELECT count(*) FROM library_intent_dispositions"
CREDENTIAL_AUTH_INVENTORY = "SELECT count(*) FROM credential_recovery_authorizations"
CREDENTIAL_DISPOSITION_INVENTORY = "SELECT jsonb_build_object('preparations',(SELECT count(*) FROM credential_recovery_preparations),'archive_attempts',(SELECT count(*) FROM credential_recovery_archive_attempts),'completions',(SELECT count(*) FROM credential_recovery_completions))"
CREDENTIAL_REFERENCE_INVENTORY = """
SELECT jsonb_build_object(
 'preparations', (SELECT COALESCE(jsonb_agg(jsonb_build_object('id',id,'account_id',account_id,'epoch',epoch,'review_hash',review_hash,'snapshot_hash',snapshot_hash) ORDER BY id),'[]'::jsonb) FROM credential_recovery_preparations),
 'archive_attempts', (SELECT COALESCE(jsonb_agg(jsonb_build_object('id',id,'account_id',account_id,'epoch',epoch,'preparation_id',preparation_id,'ordinal',ordinal,'review_hash',review_hash,'snapshot_hash',snapshot_hash) ORDER BY preparation_id,ordinal),'[]'::jsonb) FROM credential_recovery_archive_attempts),
 'completions', (SELECT COALESCE(jsonb_agg(jsonb_build_object('id',id,'account_id',account_id,'epoch',epoch,'preparation_id',preparation_id,'final_attempt_id',final_attempt_id,'review_hash',review_hash,'snapshot_hash',snapshot_hash) ORDER BY id),'[]'::jsonb) FROM credential_recovery_completions))
"""
KEY_FILES = {"file": ("master.key", 32), "passphrase": ("master.salt", 16)}
MAX_MANIFEST_BYTES = 64 * 1024 * 1024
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


def dump_snapshot(archive, paired=False):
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
            if "39" in inventory["migrations"]:
                session.stdin.write(CLEANUP_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["cleanup_observations"] = int(session.stdout.readline())
            if "40" in inventory["migrations"]:
                session.stdin.write(MEDIA_REFRESH_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["media_refresh_intents"] = int(session.stdout.readline())
            if "38" in inventory["migrations"]:
                session.stdin.write(SUBTREE_INVENTORY + ";\n")
                session.stdin.flush()
                inventory["subtrees"] = json.loads(session.stdout.readline())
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
                if paired:
                    session.stdin.write(CREDENTIAL_REFERENCE_INVENTORY + ";\n")
                    session.stdin.flush()
                    inventory["credential_references"] = json.loads(session.stdout.readline())
            with archive.open("xb") as out:
                sp.run(PG + ["pg_dump", "-Fc", "--snapshot", snapshot], stdout=out, check=True)
        finally:
            # EOF also rolls back the read-only transaction on every failure path.
            session.stdin.close()
        if session.wait() != 0:
            raise ValueError("source database snapshot failed")
    return inventory


def create(parent, data_snapshot=None, key_mode=None):
    if data_snapshot is None:
        if key_mode is not None:
            raise ValueError("key mode is only accepted with an explicit data snapshot")
        return create_bundle(parent)
    if key_mode not in ("file", "env", "passphrase"):
        raise ValueError("an explicit key mode is required with a data snapshot")
    with Snapshot(data_snapshot) as snapshot:
        if os.path.commonpath([snapshot.path.resolve(), parent.resolve()]) == str(snapshot.path.resolve()):
            raise ValueError("backup parent must be outside the data snapshot")
        return create_bundle(parent, snapshot, key_mode)


def create_bundle(parent, snapshot=None, key_mode=None):
    parent.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    bundle = Path(tempfile.mkdtemp(prefix=f"vane-backup-{stamp}-", dir=parent))
    try:
        if snapshot is not None:
            keys = bundle / "data"
            entries = snapshot.copy(keys)
            mode = key_mode
            if mode in KEY_FILES:
                name, length = KEY_FILES[mode]
                if not any(e["path"] == name and e["kind"] == "file" and e["size"] == str(length) for e in entries):
                    raise ValueError("data snapshot lacks the required key or salt file")
        else:
            keys = bundle / "keys"
            keys.mkdir()
            mode = sp.check_output(VANE + ["sh", "-ec", """
            case "${VANE_MASTER_KEY:-}" in
                '') echo file ;; hex:*|base64:*) echo env ;; *) echo passphrase ;;
            esac"""], text=True).strip()
        if snapshot is None and mode != "env":
            name, length = KEY_FILES[mode]
            with (keys / name).open("xb") as out:
                sp.run(VANE + ["sh", "-ec", 'cat "$VANE_DATA_DIR/$1"', "sh", name],
                       check=True, stdout=out)
            if (keys / name).stat().st_size != length:
                raise ValueError(f"invalid {name} length")
        archive = bundle / "vane.dump"
        inventory = dump_snapshot(archive, paired=True) if snapshot is not None else dump_snapshot(archive)
        manifest = {"format": 2 if snapshot is not None else 1, "key_mode": mode, "inventory": inventory,
                    "recovery_preparation_required": True,
                    "dump_sha256": checksum(archive)}
        if snapshot is not None:
            snapshot.inspect()
            with Snapshot(keys) as copied:
                copied.verify(entries)
            manifest["data_snapshot"] = {"entries": entries}
        with archive.open("rb") as completed:
            os.fsync(completed.fileno())
        # A manifest is the completion marker; readers cannot consume a partial backup.
        pending = bundle / "manifest.tmp"
        encoded = json.dumps(manifest, indent=2) + "\n"
        if len(encoded.encode()) > MAX_MANIFEST_BYTES:
            raise ValueError("backup manifest exceeds byte budget")
        with pending.open("x") as out:
            out.write(encoded)
            out.flush()
            os.fsync(out.fileno())
        pending.rename(bundle / "manifest.json")
        fd = os.open(bundle, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    except BaseException:
        # Keep partial output for inspection. A directory inode alone cannot
        # prove that every child still belongs to us after a concurrent change.
        print(f"Incomplete backup retained at {bundle}", file=sys.stderr)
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
    with ExitStack() as stack:
        return drill_bundle(bundle, image, stack)


def drill_bundle(bundle, image, stack):
    with (bundle / "manifest.json").open("rb") as src:
        raw = src.read(MAX_MANIFEST_BYTES + 1)
    if len(raw) > MAX_MANIFEST_BYTES:
        raise ValueError("backup manifest exceeds byte budget")
    def unique_fields(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("duplicate backup manifest field")
            result[key] = value
        return result

    manifest = json.loads(raw, object_pairs_hook=unique_fields)
    archive = bundle / "vane.dump"
    if not isinstance(manifest, dict) or type(manifest.get("format")) is not int or manifest["format"] not in (1, 2) or checksum(archive) != manifest.get("dump_sha256"):
        raise ValueError("backup format or archive checksum mismatch")
    if manifest.get("key_mode") not in ("file", "env", "passphrase") or not isinstance(manifest.get("inventory"), dict) or not isinstance(manifest["inventory"].get("migrations"), dict):
        raise ValueError("invalid backup key mode or inventory")
    paired = manifest["format"] == 2
    if paired:
        if set(manifest) != {"format", "key_mode", "inventory", "recovery_preparation_required", "dump_sha256", "data_snapshot"} or manifest["recovery_preparation_required"] is not True:
            raise ValueError("invalid paired backup manifest")
        if not isinstance(manifest["data_snapshot"], dict) or set(manifest["data_snapshot"]) != {"entries"}:
            raise ValueError("invalid paired data snapshot manifest")
        keys = (bundle / "data").absolute()
        snapshot = stack.enter_context(Snapshot(keys))
        snapshot.verify(manifest["data_snapshot"]["entries"])
    else:
        if "data_snapshot" in manifest:
            raise ValueError("legacy backup cannot declare a paired data snapshot")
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
        if "39" in restored["migrations"]:
            restored["cleanup_observations"] = int(sp.check_output(db + PSQL + ["-U", "postgres", "-c", CLEANUP_INVENTORY]))
        if "40" in restored["migrations"]:
            restored["media_refresh_intents"] = int(sp.check_output(db + PSQL + ["-U", "postgres", "-c", MEDIA_REFRESH_INVENTORY]))
        if "38" in restored["migrations"]:
            restored["subtrees"] = json.loads(sp.check_output(db + PSQL + ["-U", "postgres", "-c", SUBTREE_INVENTORY]))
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
            if paired:
                restored["credential_references"] = json.loads(sp.check_output(
                    db + PSQL + ["-U", "postgres", "-c", CREDENTIAL_REFERENCE_INVENTORY]))
        if not same_json(restored, manifest["inventory"]):
            raise ValueError("restored migrations or record counts differ from the backup snapshot")
        if not paired and any(restored.get("credential_dispositions", {}).values()):
            raise ValueError("credential recovery references require a paired data snapshot and file verification")
        sp.run(["docker", "run", "--rm", "--no-healthcheck", "--network", f"container:{pg}",
                "--user", f"{os.getuid()}:{os.getgid()}", "-v", f"{keys}:/data:ro",
                "-e", "VANE_DATABASE_URL=postgres://postgres@127.0.0.1/postgres",
                "-e", "VANE_DATA_DIR=/data", "-e", "VANE_MASTER_KEY",
                image, "verify-restore"], env=env, check=True)
        if paired:
            snapshot.verify(manifest["data_snapshot"]["entries"])
        print(f"Restore verified: migrations {', '.join(sorted(restored['migrations'], key=int))}, "
              f"{restored['sync_tasks']} tasks, {restored['account_event_sources']} event sources, "
              f"{restored['task_event_jobs']} event jobs, {restored['task_prewarm']} prewarm records, "
              f"deletion records {restored['deletions_by_resolution'] or {}}")
    finally:
        sp.run(["docker", "rm", "-fv", pg], stdout=sp.DEVNULL, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    creation = commands.add_parser("create", help="create a private backup directory")
    creation.add_argument("parent", type=Path)
    creation.add_argument("--data-snapshot", type=Path, help="quiescent, independent /data snapshot; never stop or modify the source")
    creation.add_argument("--key-mode", choices=("file", "env", "passphrase"), help="required with --data-snapshot; no live core inspection")
    restore = commands.add_parser("drill", help="verify a backup in a disposable PostgreSQL 18 instance")
    restore.add_argument("bundle", type=Path)
    restore.add_argument("--image", default="vane:local", help="Vane image containing verify-restore")
    args = parser.parse_args()
    os.umask(0o077)
    if args.command == "create":
        create(args.parent, args.data_snapshot, args.key_mode)
    else:
        drill(args.bundle, args.image)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        main()
    except (OSError, ValueError, KeyError, sp.CalledProcessError) as e:
        sys.exit(f"Backup operation failed: {e}")
