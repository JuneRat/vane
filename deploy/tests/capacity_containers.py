#!/usr/bin/env python3
"""Measure an offline fixture and PostgreSQL in one Docker working-set budget.

The fixture image contains core, four proxies, mocks and load clients. No host
configuration or Docker socket is mounted; its network has no external route.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
import uuid


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, stderr=subprocess.STDOUT).strip()


def memory_bytes(value):
    match = re.fullmatch(r"([0-9.]+)(B|KiB|MiB|GiB|kB|MB|GB)", value.strip())
    if not match:
        raise ValueError("unrecognized Docker memory unit")
    factors = {"B": 1, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3,
               "kB": 1000, "MB": 1000**2, "GB": 1000**3}
    return int(float(match[1]) * factors[match[2]])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, help="fixed local fixture image ID")
    parser.add_argument("--report", required=True, type=Path)
    parser.add_argument("--videos", default=100_000, type=int)
    args = parser.parse_args()
    if not 1000 <= args.videos <= 100_000:
        parser.error("videos must be 1000..100000")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", args.image):
        parser.error("use an immutable local image ID")
    report = args.report.resolve()
    if any(report.with_suffix(suffix).exists() for suffix in (".json", ".log", ".containers.json")):
        parser.error("output already exists")
    report.parent.mkdir(parents=True, exist_ok=True)
    prefix = "vane-full-window-" + uuid.uuid4().hex[:12]
    network, pg, workload = prefix, prefix + "-pg", prefix + "-workload"
    created = []
    samples = []
    began = time.monotonic()
    try:
        docker("network", "create", "--internal", "--label", "vane.test=full-window", network)
        created.append(("network", network))
        docker("run", "--detach", "--pull=never", "--name", pg, "--network", network,
               "--network-alias", "database", "--label", "vane.test=full-window", "--memory=1g", "--memory-swap=1g",
               "--env", "POSTGRES_USER=fixture", "--env", "POSTGRES_DB=capacity",
               "--env", "POSTGRES_HOST_AUTH_METHOD=trust", "postgres:18-alpine",
               "-c", "shared_buffers=128MB", "-c", "max_connections=80")
        created.append(("container", pg))
        for _ in range(60):
            ready = subprocess.run(["docker", "exec", pg, "pg_isready", "-U", "fixture", "-d", "capacity"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if ready.returncode == 0:
                break
            time.sleep(.5)
        else:
            raise RuntimeError("owned PostgreSQL did not become ready")
        with tempfile.TemporaryDirectory(prefix="vane-full-window-output-") as directory:
            # Only this owned output directory is shared with the unprivileged fixture.
            Path(directory).chmod(0o777)
            docker("run", "--detach", "--pull=never", "--name", workload, "--network", network,
                   "--label", "vane.test=full-window", "--memory=3g", "--memory-swap=3g", "--pids-limit=256",
                   "--mount", f"type=bind,source={directory},target=/reports",
                   "--env", "VANE_TEST_DATABASE_URL=postgres://fixture@database/capacity",
                   "--env", f"VANE_CAPACITY_VIDEOS={args.videos}", "--env", "VANE_CAPACITY_FULL_WINDOW=1",
                   "--env", "VANE_CAPACITY_REPORT=/reports/report.json", args.image)
            created.append(("container", workload))
            while docker("inspect", "--format", "{{.State.Running}}", workload) == "true":
                batch = [json.loads(line) for line in docker("stats", "--no-stream", "--format", "{{json .}}", pg, workload).splitlines()]
                samples.append({"elapsed_secs": time.monotonic()-began, "containers": batch,
                                "combined_working_set_bytes": sum(memory_bytes(s["MemUsage"].split("/")[0]) for s in batch)})
                time.sleep(1)
            code = int(docker("inspect", "--format", "{{.State.ExitCode}}", workload))
            oom = {name: docker("inspect", "--format", "{{.State.OOMKilled}}", name) == "true" for name in (pg, workload)}
            report.with_suffix(".log").write_text(docker("logs", workload) + "\n")
            source = Path(directory) / "report.json"
            if source.exists():
                report.write_bytes(source.read_bytes())
            evidence = {"scope": "Docker working set for PostgreSQL plus one fixture container containing core, four proxies, parent, mocks and load clients; native RSS is separate",
                        "budget_bytes": 4*1024**3, "container_limits_bytes": {pg: 1024**3, workload: 3*1024**3},
                        "image": args.image, "network_internal": True, "exit_code": code, "oom_killed": oom,
                        "samples": samples, "peak_combined_working_set_bytes": max((s["combined_working_set_bytes"] for s in samples), default=0),
                        "budget_passed": code == 0 and bool(samples) and not any(oom.values()) and all(s["combined_working_set_bytes"] <= 4*1024**3 for s in samples),
                        "sampling": "Docker CLI rounded working set in a single stats batch; sampling peak, not kernel high-water mark"}
            report.with_suffix(".containers.json").write_text(json.dumps(evidence, indent=2) + "\n")
            print(f"Full-window exit={code}; report={report}")
            return code
    finally:
        for kind, name in reversed(created):
            if kind == "container":
                docker("rm", "--force", "--volumes", name)
            else:
                docker("network", "rm", name)


if __name__ == "__main__":
    raise SystemExit(main())
