#!/usr/bin/env python3
"""Run an offline release capacity experiment against an owned PostgreSQL 18.

Uses only Python's standard library, Docker, cargo and the repository fixture.
No production configuration is loaded; all external services are loopback mocks.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import time
import uuid


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--videos", type=int, default=100_000)
    parser.add_argument("--rounds", type=int, default=30,
                        help="requests per session, spaced 2 seconds apart (default: 30)")
    parser.add_argument("--report", type=Path, required=True)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--scheduled", action="store_true",
                       help="compare four proxies with incremental cron, scheduled prewarm and organizer planning")
    modes.add_argument("--profile-preparation", action="store_true",
                        help="profile current materialization preparation, then cancel via the API; not capacity acceptance")
    modes.add_argument("--full-window", action="store_true",
                        help="measure continuous five-session playback and two actual library tasks, reusing earlier proxy matrices")
    args = parser.parse_args()
    if args.scheduled and args.rounds != 30:
        parser.error("scheduled mode requires 30 rounds")
    if not 1_000 <= args.videos <= 100_000 or not 5 <= args.rounds <= 120:
        parser.error("videos must be 1000..100000 and rounds 5..120")
    report = args.report.resolve()
    report.parent.mkdir(parents=True, exist_ok=True)
    if report.exists():
        parser.error("report already exists; choose a new output path")
    root = Path(__file__).resolve().parents[2]
    name = f"vane-capacity-{uuid.uuid4().hex[:12]}"
    created = False
    process = None
    samples = []
    began = time.monotonic()
    try:
        docker("run", "--detach", "--name", name, "--label", "vane.test=capacity",
               "--publish", "127.0.0.1::5432", "--memory=1g",
               "--env", "POSTGRES_USER=fixture", "--env", "POSTGRES_DB=capacity",
               "--env", "POSTGRES_HOST_AUTH_METHOD=trust", "postgres:18-alpine",
               "-c", "shared_buffers=128MB", "-c", "max_connections=80")
        created = True
        port = docker("port", name, "5432").rsplit(":", 1)[1]
        for _ in range(60):
            ready = subprocess.run(["docker", "exec", name, "pg_isready", "-U", "fixture", "-d", "capacity"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if ready.returncode == 0:
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("owned PostgreSQL did not become ready")
        environment = os.environ.copy()
        environment.pop("VANE_CAPACITY_PROFILE_PREPARATION", None)
        environment.pop("VANE_CAPACITY_FULL_WINDOW", None)
        environment.pop("VANE_CAPACITY_SCHEDULED", None)
        if args.scheduled:
            environment["VANE_CAPACITY_SCHEDULED"] = "1"
        environment.update(CARGO_BUILD_JOBS="2", VANE_TEST_DATABASE_URL=f"postgres://fixture@127.0.0.1:{port}/capacity",
                           VANE_CAPACITY_VIDEOS=str(args.videos), VANE_CAPACITY_ROUNDS=str(args.rounds),
                           VANE_CAPACITY_REPORT=str(report))
        if args.profile_preparation:
            environment["VANE_CAPACITY_PROFILE_PREPARATION"] = "1"
        if args.full_window:
            environment["VANE_CAPACITY_FULL_WINDOW"] = "1"
        command = ["cargo", "test", "--release", "-p", "vane-server", "--features", "capacity-tests", "--test", "capacity",
                   "offline_capacity", "--", "--ignored", "--exact", "--nocapture"]
        with report.with_suffix(".log").open("x") as log:
            process = subprocess.Popen(command, cwd=root, env=environment,
                                       stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            while process.poll() is None:
                sample = json.loads(docker("stats", "--no-stream", "--format", "{{json .}}", name))
                samples.append({"elapsed_secs": time.monotonic() - began,
                                "memory": sample["MemUsage"], "cpu": sample["CPUPerc"],
                                "pids": sample["PIDs"]})
                time.sleep(1)
        result = {"scope": "PostgreSQL container only; Docker stats working set, separate from native core/proxy RSS",
                  "memory_limit_bytes": 1024 ** 3, "shared_buffers": "128MB",
                  "exit_code": process.returncode, "samples": samples}
        report.with_suffix(".postgres.json").write_text(json.dumps(result, indent=2) + "\n")
        print(f"Capacity exit={process.returncode}; report={report}; log={report.with_suffix('.log')}")
        return process.returncode
    finally:
        if process is not None and process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        if created:
            docker("rm", "--force", "--volumes", name)


if __name__ == "__main__":
    raise SystemExit(main())
