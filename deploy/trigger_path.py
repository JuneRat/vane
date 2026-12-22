#!/usr/bin/env python3
"""Submit, inspect, wait for or cancel a task-scoped persistent library request."""
import argparse
import http.client
import json
import math
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

STATES = {"waiting", "running", "needs_review", "succeeded", "failed", "cancelled"}
ISSUES = {
    "capacity", "busy", "disabled", "cloud_unavailable", "rate_limited",
    "binding_changed", "authorization_revoked", "target_changed", "stopping",
    "incomplete", "execution_failed", "organizer_blocked", "archive_facts_changed",
    "archive_root_changed",
}
EXIT_CODES = {"succeeded": 0, "failed": 3, "cancelled": 4, "needs_review": 5}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def identity(value):
    if not isinstance(value, str):
        raise ValueError("invalid request identity")
    result = uuid.UUID(value)
    if result.int == 0:
        raise ValueError("invalid request identity")
    return str(result)


def payload(path, parent_of_file=False):
    if not path or len(path.encode("utf-8")) > 1024 or any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise ValueError("invalid remote path")
    if "\\" in path or any(part in (".", "..") for part in path.split("/")):
        raise ValueError("invalid remote path")
    if parent_of_file:
        path = path.rpartition("/")[0]
    if not path or path == "/" or not path.strip("/").strip():
        raise ValueError("select a directory below the task root")
    if "//" in path or (not path.startswith("/") and path.endswith("/")) or len(path.strip("/").split("/")) > 64:
        raise ValueError("invalid remote path")
    return {"path": path}


def validate_key(key):
    if not isinstance(key, str) or not 1 <= len(key) <= 128 or any(not 33 <= ord(c) <= 126 for c in key):
        raise ValueError("a stable visible ASCII idempotency key is required")
    return key


def connection(base, token):
    if any(ord(c) < 33 or ord(c) == 127 for c in base):
        raise ValueError("invalid VANE_TRIGGER_URL")
    url = urllib.parse.urlsplit(base)
    _ = url.port
    if url.scheme not in ("http", "https") or not url.hostname or url.username or url.password or url.query or url.fragment or url.path not in ("", "/"):
        raise ValueError("invalid VANE_TRIGGER_URL")
    if not token or len(token) > 256 or any(not 33 <= ord(c) <= 126 for c in token):
        raise ValueError("VANE_LIBRARY_TOKEN is required")
    return base.rstrip("/")


def public_result(value, expected_id=None, expected_task=None):
    if not isinstance(value, dict):
        raise ValueError("invalid request response")
    request_id = identity(value.get("request_id"))
    task_id = identity(value.get("task_id"))
    if identity(value.get("run_id")) != request_id or (expected_id is not None and request_id != expected_id) or (expected_task is not None and task_id != expected_task):
        raise ValueError("request identity changed")
    state, issue = value.get("state"), value.get("issue")
    if not isinstance(state, str) or state not in STATES or (issue is not None and (not isinstance(issue, str) or issue not in ISSUES)) or type(value.get("cancel_requested")) is not bool:
        raise ValueError("invalid request state")
    return {
        "request_id": request_id, "run_id": request_id, "task_id": task_id,
        "state": state, "issue": issue, "cancel_requested": value["cancel_requested"],
    }


def send(base, token, action, request_id=None, body=None, key=None, opener=None, timeout=15, expected_task=None):
    base = connection(base, token)
    if action == "submit":
        key = validate_key(key)
        method, suffix, status = "POST", "", 202
    else:
        request_id = identity(request_id)
        if action == "show":
            method, suffix, status = "GET", "/" + request_id, 200
        elif action == "cancel":
            method, suffix, status = "POST", "/" + request_id + "/cancel", 202
        else:
            raise ValueError("invalid request action")
    headers = {"Authorization": "Bearer " + token, "Accept": "application/json"}
    if key is not None:
        headers["Idempotency-Key"] = key
    if body is not None:
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(
        base + "/api/v1/library/requests" + suffix,
        data=json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None,
        headers=headers, method=method,
    )
    opener = opener or urllib.request.build_opener(NoRedirect())
    with opener.open(request, timeout=timeout) as response:
        if response.status != status:
            raise ValueError("unexpected request status")
        raw = response.read(65537)
        if len(raw) > 65536:
            raise ValueError("invalid request response")
        return public_result(json.loads(raw), request_id, expected_task)


def wait(base, token, request_id, wait_secs=300, poll_secs=2, opener=None, clock=time.monotonic, sleep=time.sleep):
    if not math.isfinite(wait_secs) or not 0 < wait_secs <= 86400 or not math.isfinite(poll_secs) or not 0.1 <= poll_secs <= 60:
        raise ValueError("invalid waiting limits")
    request_id = identity(request_id)
    deadline = clock() + wait_secs
    result = None
    while True:
        remaining = deadline - clock()
        if remaining <= 0:
            return 6, {"request_id": request_id, "outcome": "timed_out", "request": result}
        try:
            result = send(base, token, "show", request_id, opener=opener, timeout=min(15, remaining), expected_task=result["task_id"] if result else None)
        except (TimeoutError, urllib.error.URLError) as error:
            timed_out = isinstance(error, TimeoutError) or isinstance(error.reason, TimeoutError)
            if not timed_out or clock() < deadline:
                raise
            return 6, {"request_id": request_id, "outcome": "timed_out", "request": result}
        if clock() >= deadline:
            return 6, {"request_id": request_id, "outcome": "timed_out", "request": result}
        if result["state"] in EXIT_CODES:
            return EXIT_CODES[result["state"]], result
        sleep(min(poll_secs, max(0, deadline - clock())))


def bounded_number(minimum, maximum):
    def parse(value):
        try:
            number = float(value)
        except ValueError as error:
            raise argparse.ArgumentTypeError("expected a number") from error
        if not math.isfinite(number) or not minimum <= number <= maximum:
            raise argparse.ArgumentTypeError("number is outside the allowed range")
        return number
    return parse


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    submit = commands.add_parser("submit", help="persist a directory request using a saved stable key")
    submit.add_argument("--path", required=True, help="remote directory below the credential's task root")
    submit.add_argument("--idempotency-key", required=True)
    submit.add_argument("--parent-of-file", action="store_true")
    for action in ("show", "wait", "cancel"):
        command = commands.add_parser(action)
        command.add_argument("request_id")
        if action == "wait":
            command.add_argument("--wait-secs", type=bounded_number(0.001, 86400), default=300)
            command.add_argument("--poll-secs", type=bounded_number(0.1, 60), default=2)
    args = parser.parse_args(argv)
    try:
        base = os.environ.get("VANE_TRIGGER_URL", "http://127.0.0.1:10032")
        token = os.environ.get("VANE_LIBRARY_TOKEN", "")
        connection(base, token)
        if args.action == "submit":
            result = send(base, token, "submit", body=payload(args.path, args.parent_of_file), key=args.idempotency_key)
        elif args.action == "wait":
            code, result = wait(base, token, args.request_id, args.wait_secs, args.poll_secs)
            print(json.dumps(result))
            return code
        else:
            result = send(base, token, args.action, args.request_id)
    except urllib.error.HTTPError as error:
        print("request rejected: HTTP " + str(error.code), file=sys.stderr)
        return 1
    except (ValueError, UnicodeError, OSError, urllib.error.URLError, http.client.HTTPException):
        print("request failed; check the path, stable key, service and task-scoped credential", file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
