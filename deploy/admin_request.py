#!/usr/bin/env python3
"""Submit one durable NAS scan with a saved key, then wait for its request result."""

import argparse
import json
import subprocess
import sys
import uuid


ADMIN = ["docker", "compose", "exec", "-T", "vane", "vane", "admin"]


def run(args, execute=subprocess.run):
    # All validation, authentication, HTTP and state interpretation stay in vane.
    # The caller owns the key and must reuse it after any lost receipt.
    submit = ADMIN + [
        "tasks", "run", args.task, "--mode", args.mode,
        "--idempotency-key", args.idempotency_key,
    ]
    if args.directory is not None:
        submit += ["--directory", args.directory]
    if args.force:
        submit += ["--force"]
    result = execute(submit, stdout=subprocess.PIPE, check=False)
    if result.returncode:
        return result.returncode
    try:
        accepted = json.loads(result.stdout)
        request_id = str(uuid.UUID(accepted["request_id"]))
        if uuid.UUID(accepted["task_id"]) != uuid.UUID(args.task):
            raise ValueError("wrong task")
    except (ValueError, KeyError, TypeError, AttributeError):
        print("invalid acceptance response; retry with the same key and options", file=sys.stderr)
        return 1
    # Never wait on the preallocated run_id: its row might not exist yet.
    result = execute(ADMIN + [
        "requests", "wait", request_id, "--task", args.task,
        "--poll-secs", str(args.poll_secs), "--wait-secs", str(args.wait_secs),
    ], check=False)
    return result.returncode


def bounded(minimum, maximum):
    def parse(value):
        try:
            number = int(value)
        except ValueError as error:
            raise argparse.ArgumentTypeError("invalid integer") from error
        if not minimum <= number <= maximum:
            raise argparse.ArgumentTypeError(f"must be {minimum}–{maximum}")
        return number
    return parse


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--task", required=True)
    parser.add_argument("--idempotency-key", required=True, help="save before submission; reuse for retries")
    parser.add_argument("--mode", required=True, choices=["FULL", "INCREMENTAL"])
    parser.add_argument("--directory")
    parser.add_argument("--force", action="store_true")
    # Validate waiting options before submitting work, even though the CLI also checks them.
    parser.add_argument("--poll-secs", type=bounded(1, 60), default=2)
    parser.add_argument("--wait-secs", type=bounded(1, 86400), default=300)
    args = parser.parse_args()
    try:
        return run(args)
    except OSError:
        print("could not execute the admin CLI; retry with the same key and options", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
