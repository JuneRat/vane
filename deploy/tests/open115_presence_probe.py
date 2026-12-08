#!/usr/bin/env python3
"""Opt-in, read-only evidence collection for /open/folder/get_info.

No token refresh, writes, retry, pagination, or Missing classification. The
caller supplies known IDs; their history must be established independently.
Only allowlisted facts leave this tool. See docs/library-reconciliation.md.
"""
import argparse
import hashlib
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from open115_events_probe import MAX_BODY, NoRedirect, ProbeError, private_file


BASE = "https://proapi.115.com"
MAX_IDS = 16
DELAY = 5.1


def identifier(value):
    if isinstance(value, bool) or not isinstance(value, (str, int)):
        return None
    text = str(value)
    if not re.fullmatch(r"0|[1-9][0-9]{0,19}", text) or int(text) > 2**64 - 1:
        return None
    return text


def success(status, body):
    return (status == 200 and isinstance(body, dict)
            and body.get("state") is True
            and all(body.get(key) is None or type(body[key]) is int and body[key] == 0
                    for key in ("code", "errno")))


def facts(status, body):
    """Do not copy messages, names, paths, pickcodes, links, or arbitrary keys."""
    body = body if isinstance(body, dict) else {}
    data = body.get("data")
    shape = ("object" if isinstance(data, dict) else "array" if isinstance(data, list)
             else "null" if data is None else "other")
    raw_id = data.get("file_id") if isinstance(data, dict) else None
    return {
        "http_status": status,
        "state": body.get("state") if type(body.get("state")) is bool else None,
        "code": body.get("code") if type(body.get("code")) is int else None,
        "errno": body.get("errno") if type(body.get("errno")) is int else None,
        "data_shape": shape,
        "data_count": len(data) if isinstance(data, list) else None,
        "file_id": identifier(raw_id),
        "file_id_encoding": ("string" if isinstance(raw_id, str)
                             else "integer" if type(raw_id) is int else None),
    }


class Client:
    def __init__(self, token, opener=None, clock=time.monotonic, sleep=time.sleep):
        self.token = token
        self.opener = opener or urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect())
        self.clock, self.sleep, self.last_call = clock, sleep, None

    def get(self, path, query=(), token=None):
        if path not in ("/open/user/info", "/open/folder/get_info"):
            raise ProbeError("unsupported probe endpoint")
        if self.last_call is not None:
            self.sleep(max(0, self.last_call + DELAY - self.clock()))
        self.last_call = self.clock()
        suffix = "?" + urllib.parse.urlencode(query) if query else ""
        request = urllib.request.Request(BASE + path + suffix, headers={
            "Authorization": "Bearer " + (self.token if token is None else token),
            "User-Agent": "vane-open115", "Accept": "application/json",
        })
        try:
            try:
                response = self.opener.open(request, timeout=25)
            except urllib.error.HTTPError as error:
                response = error
            with response:
                status = response.code
                raw = response.read(MAX_BODY + 1)
        except (OSError, ValueError, urllib.error.URLError):
            raise ProbeError("identity request failed") from None
        if len(raw) > MAX_BODY:
            raise ProbeError("identity response exceeds limit")
        if status == 429 or status >= 500:
            raise ProbeError("upstream unavailable: HTTP " + str(status))
        try:
            body = json.loads(raw)
        except (ValueError, UnicodeError):
            raise ProbeError("invalid identity JSON response") from None
        return status, body

    def account(self):
        status, body = self.get("/open/user/info")
        data = body.get("data") if isinstance(body, dict) else None
        uid = identifier(data.get("user_id")) if isinstance(data, dict) else None
        if not success(status, body) or uid is None or uid == "0":
            raise ProbeError("account identity unavailable; no refresh attempted")
        return hashlib.sha256(uid.encode("ascii")).hexdigest()


def sample(client, ids, invalid_token_control=False):
    # Complete validation before the first network request.
    if (not 1 <= len(ids) <= MAX_IDS or len(set(ids)) != len(ids)
            or any(type(value) is not str or identifier(value) != value or value == "0"
                   for value in ids)):
        raise ProbeError("supply 1 to 16 distinct, non-root decimal file IDs")
    started = int(time.time())
    account = client.account()
    samples = []
    for file_id in ids:
        status, body = client.get("/open/folder/get_info", [("file_id", file_id)])
        observed = facts(status, body)
        observed["observed_at_unix"] = int(time.time())
        observed["query_id"] = file_id
        observed["matching_present_id"] = (success(status, body)
                                           and observed["file_id"] == file_id)
        samples.append(observed)
        if status in (401, 403) or any(
                observed[key] is not None and 40100000 <= observed[key] <= 40149999
                for key in ("code", "errno")):
            raise ProbeError("authorization/request failure; no refresh attempted")
    if client.account() != account:
        raise ProbeError("account identity changed; discard this sample")
    report = {
        "format_version": 1, "started_at_unix": started,
        "sampled_at_unix": int(time.time()),
        "endpoint": "/open/folder/get_info", "account_sha256": account,
        "account_stable": True, "samples": samples,
        "missing_semantics_verified": False,
    }
    if invalid_token_control:
        status, body = client.get("/open/folder/get_info", [("file_id", ids[0])],
                                  token="vane-intentionally-invalid-token")
        report["invalid_token_control"] = facts(status, body)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--token-file", required=True,
                        help="user-owned private access-token file; no refresh token")
    parser.add_argument("--file-id", action="append", required=True)
    parser.add_argument("--invalid-token-control", action="store_true")
    args = parser.parse_args()
    try:
        report = sample(Client(private_file(args.token_file)), args.file_id,
                        args.invalid_token_control)
        print(json.dumps(report, ensure_ascii=False, indent=2))
    except ProbeError as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
