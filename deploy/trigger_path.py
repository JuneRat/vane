#!/usr/bin/env python3
"""Send a standard directory trigger from NAS automation; never print secrets."""
import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def payload(path, task_id=None, force=False, parent_of_file=False):
    if not path or len(path.encode("utf-8")) > 1024 or any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise ValueError("invalid remote path")
    if "\\" in path or any(part in (".", "..") for part in path.split("/")):
        raise ValueError("invalid remote path")
    if parent_of_file:
        path = path.rpartition("/")[0]
    if not path or path == "/":
        raise ValueError("select a directory below the task root")
    out = {"path": path}
    if task_id:
        out["task_id"] = str(uuid.UUID(task_id))
    elif not path.startswith("/"):
        raise ValueError("relative paths require a task id")
    if force:
        out["force"] = True
    return out


def send(base, secret, body, opener=None):
    url = urllib.parse.urlsplit(base)
    if url.scheme not in ("http", "https") or not url.hostname or url.username or url.password or url.query or url.fragment:
        raise ValueError("invalid VANE_TRIGGER_URL")
    if not secret or any(ord(c) < 32 or ord(c) == 127 for c in secret):
        raise ValueError("VANE_WEBHOOK_SECRET is required")
    request = urllib.request.Request(
        base.rstrip("/") + "/api/v1/sync/trigger-path",
        data=json.dumps(body, ensure_ascii=False).encode("utf-8"),
        headers={"Authorization": "Bearer " + secret, "Content-Type": "application/json"},
        method="POST",
    )
    opener = opener or urllib.request.build_opener(NoRedirect())
    with opener.open(request, timeout=15) as response:
        if response.status != 202:
            raise ValueError("trigger was not accepted")
        raw = response.read(65537)
        if len(raw) > 65536:
            raise ValueError("invalid trigger response")
        result = json.loads(raw)
        if not isinstance(result, dict) or not isinstance(result.get("run_id"), str):
            raise ValueError("invalid trigger response")
        return {"accepted": True, "run_id": str(uuid.UUID(result["run_id"]))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--path", required=True, help="remote directory path, not a NAS local path")
    parser.add_argument("--task-id")
    parser.add_argument("--parent-of-file", action="store_true")
    parser.add_argument("--force", action="store_true", help="explicitly admit a disabled task")
    args = parser.parse_args()
    try:
        body = payload(args.path, args.task_id, args.force, args.parent_of_file)
        result = send(os.environ.get("VANE_TRIGGER_URL", "http://127.0.0.1:19799"), os.environ.get("VANE_WEBHOOK_SECRET", ""), body)
    except urllib.error.HTTPError as error:
        print("trigger rejected: HTTP " + str(error.code), file=sys.stderr)
        return 1
    except (ValueError, KeyError, OSError, urllib.error.URLError):
        print("trigger failed; check the remote path, service and webhook configuration", file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
