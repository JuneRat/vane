#!/usr/bin/env python3
"""Read-only, opt-in 115 behavior-log probe. No production sync integration.

Python 3.9+; standard library only. Cookie and observations stay in a private,
gitignored directory. Public protocol reference and limits are in
docs/open115-events.md. No upstream response bodies are printed.
"""
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys
import time
import urllib.error
import urllib.parse
import urllib.request


ENDPOINTS = {
    "app": "https://proapi.115.com/android/behavior/detail",
    "web": "https://webapi.115.com/behavior/detail",
}
EVENT_NAMES = {
    1: "upload_image_file", 2: "upload_file", 3: "star_image", 4: "star_file",
    5: "move_image_file", 6: "move_file", 7: "browse_image", 8: "browse_video",
    9: "browse_audio", 10: "browse_document", 14: "receive_files",
    17: "new_folder", 18: "copy_folder", 19: "folder_label", 20: "folder_rename",
    22: "delete_file", 23: "copy_file", 24: "file_rename",
}
MAX_BODY = 2 * 1024 * 1024


class ProbeError(Exception):
    """Only fixed diagnostics or validated numeric codes may leave the tool."""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def private_file(path):
    """Read a user-owned 0600 regular file without following its final symlink."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except OSError:
        raise ProbeError("cannot open private credential file") from None
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(source.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ProbeError("credential file must be owned by you, regular and mode 600")
        raw = source.read(16385)
    if len(raw) > 16384:
        raise ProbeError("credential file too large")
    try:
        value = raw.decode("ascii").strip()
    except UnicodeError:
        raise ProbeError("invalid credential encoding") from None
    if not value or any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
        raise ProbeError("invalid credential header")
    return value


def account_key(cookie):
    parts = {}
    for part in cookie.split(";"):
        key, sep, value = part.strip().partition("=")
        if sep:
            parts[key] = value
    if not all(parts.get(key) for key in ("UID", "CID", "SEID", "KID")):
        raise ProbeError("Cookie must contain UID, CID, SEID and KID")
    uid = parts["UID"].split("_", 1)[0]
    if not re.fullmatch(r"[0-9]+", uid):
        raise ProbeError("invalid Cookie account ID")
    return hashlib.sha256(uid.encode()).hexdigest()


def number(value, field, maximum=None):
    if isinstance(value, bool) or not isinstance(value, (str, int)):
        raise ProbeError("invalid " + field)
    raw = str(value)
    if not re.fullmatch(r"[0-9]{1,64}", raw):
        raise ProbeError("invalid " + field)
    result = int(raw)
    if maximum is not None and result > maximum:
        raise ProbeError("invalid " + field)
    return result


def normalize_event(raw):
    if not isinstance(raw, dict):
        raise ProbeError("invalid event row")
    event = {
        "id": str(number(raw.get("id"), "event ID")),
        "file_id": str(number(raw.get("file_id"), "file ID")),
        "type": number(raw.get("type"), "event type", 10000),
        "update_time": number(raw.get("update_time"), "event time", 253402300799),
    }
    event["event_name"] = EVENT_NAMES.get(event["type"], "unknown")
    # IDs are deliberately strings, including those received as JSON numbers.
    # No download links, pickcodes, cookies or arbitrary upstream keys survive.
    for key in ("parent_id", "pid", "cid"):
        if key in raw and raw[key] not in (None, ""):
            event[key] = str(number(raw[key], "parent ID"))
    for key in ("file_category", "file_type", "available"):
        if key in raw and raw[key] not in (None, ""):
            event[key] = number(raw[key], "event file classification", 100000)
    if isinstance(raw.get("file_name"), str):
        event["name_sha256"] = hashlib.sha256(raw["file_name"].encode()).hexdigest()
    event["has_file_name"] = isinstance(raw.get("file_name"), str)
    return event


def decode_page(body):
    if not isinstance(body, dict):
        raise ProbeError("invalid response envelope")
    for key in ("errno", "code"):
        code = body.get(key)
        if code not in (None, 0, "0", ""):
            safe = str(code) if isinstance(code, int) and not isinstance(code, bool) else "unknown"
            raise ProbeError("upstream business error " + safe)
    if body.get("state") not in (True, 1):
        raise ProbeError("upstream did not confirm success")
    data = body.get("data")
    if not isinstance(data, dict) or not isinstance(data.get("list"), list):
        raise ProbeError("missing event list")
    return [normalize_event(row) for row in data["list"]]


class Client:
    def __init__(self, cookie, endpoint, delay=5.1, opener=None):
        self.cookie = cookie
        self.endpoint = ENDPOINTS[endpoint]
        self.delay = max(5.1, delay)
        self.last_call = None
        self.opener = opener or urllib.request.build_opener(NoRedirect())

    def page(self, offset, limit):
        if self.last_call is not None:
            time.sleep(max(0, self.last_call + self.delay - time.monotonic()))
        self.last_call = time.monotonic()
        query = urllib.parse.urlencode({"offset": offset, "limit": limit})
        req = urllib.request.Request(self.endpoint + "?" + query, headers={
            "Cookie": self.cookie, "User-Agent": "Mozilla/5.0", "Accept": "application/json",
        })
        try:
            with self.opener.open(req, timeout=20) as response:
                raw = response.read(MAX_BODY + 1)
            if len(raw) > MAX_BODY:
                raise ProbeError("upstream response too large")
            return decode_page(json.loads(raw))
        except urllib.error.HTTPError as error:
            raise ProbeError("upstream HTTP " + str(error.code)) from None
        except (OSError, ValueError):
            raise ProbeError("upstream network failure or invalid JSON") from None


def open_store(path, account):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    if path.parent.is_symlink() or path.parent.stat().st_mode & 0o022:
        raise ProbeError("observation directory must not be writable by other users or a symlink")
    try:
        fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    except OSError:
        raise ProbeError("cannot open private observation database") from None
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ProbeError("observation database must be owned by you, regular and mode 600")
    finally:
        os.close(fd)
    db = sqlite3.connect(path)
    db.executescript("""
        CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS polls (
            id INTEGER PRIMARY KEY, started REAL NOT NULL, ended REAL,
            endpoint TEXT NOT NULL, complete INTEGER NOT NULL DEFAULT 0,
            stop_reason TEXT, pages INTEGER NOT NULL DEFAULT 0, cutoff INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS observations (
            poll_id INTEGER NOT NULL REFERENCES polls(id), event_id TEXT NOT NULL,
            file_id TEXT NOT NULL, event_type INTEGER NOT NULL, event_time INTEGER NOT NULL,
            observed_at REAL NOT NULL, fields TEXT NOT NULL,
            PRIMARY KEY(poll_id, event_id));
        CREATE TABLE IF NOT EXISTS markers (
            id INTEGER PRIMARY KEY, at REAL NOT NULL, channel TEXT NOT NULL,
            action TEXT NOT NULL, file_id TEXT NOT NULL);
    """)
    row = db.execute("SELECT value FROM settings WHERE key='account'").fetchone()
    if row is not None and row[0] != account:
        db.close()
        raise ProbeError("observation database belongs to a different account")
    db.execute("INSERT OR IGNORE INTO settings VALUES ('account', ?)", (account,))
    db.commit()
    return db


def sample(db, client, endpoint, since, page_size=100, max_pages=5):
    """Restart every poll at page zero and overlap time; retain every event ID.

    Failed/truncated polls remain visible but never advance a checkpoint.
    Offset pagination is not a stable snapshot. 'complete' only means this
    bounded traversal reached its requested time boundary or an empty page.
    It never asserts that the upstream recorded every operation.
    """
    started = time.time()
    poll = db.execute("INSERT INTO polls(started, endpoint, cutoff) VALUES (?, ?, ?)",
                      (started, endpoint, since)).lastrowid
    db.commit()
    offset, pages, previous_time = 0, 0, None
    seen = set()
    stop, complete = "page_limit", False
    try:
        for _ in range(max_pages):
            events = client.page(offset, page_size)
            pages += 1
            if not events:
                stop, complete = "empty_page", True
                break
            if all(event["id"] in seen for event in events):
                raise ProbeError("pagination repeated an entire page")
            crossed = False
            for event in events:
                if previous_time is not None and event["update_time"] > previous_time:
                    raise ProbeError("event order is not descending by time")
                previous_time = event["update_time"]
                seen.add(event["id"])
                if event["update_time"] < since:
                    crossed = True
                    continue
                db.execute("INSERT OR REPLACE INTO observations VALUES (?, ?, ?, ?, ?, ?, ?)",
                           (poll, event["id"], event["file_id"], event["type"],
                            event["update_time"], time.time(), json.dumps(event, sort_keys=True)))
            db.commit()
            if crossed:
                stop, complete = "time_boundary", True
                break
            # Do not trust count, next_page, or short pages as completeness proof.
            offset += len(events)
    except ProbeError:
        db.rollback()
        db.execute("UPDATE polls SET ended=?, stop_reason='error', pages=? WHERE id=?",
                   (time.time(), pages, poll))
        db.commit()
        raise
    db.execute("UPDATE polls SET ended=?, complete=?, stop_reason=?, pages=? WHERE id=?",
               (time.time(), int(complete), stop, pages, poll))
    if complete:
        key = "last_complete:" + endpoint
        db.execute("INSERT OR REPLACE INTO settings VALUES (?, ?)", (key, str(poll)))
    db.commit()
    rows = db.execute("SELECT event_type, COUNT(*) FROM observations WHERE poll_id=? GROUP BY event_type",
                      (poll,)).fetchall()
    return {"poll_id": poll, "complete": complete, "stop_reason": stop, "pages": pages,
            "events": sum(row[1] for row in rows),
            "types": {EVENT_NAMES.get(kind, str(kind)): count for kind, count in rows}}


def compare(db, before, after):
    """Compare equal traversal windows, without using the local clock as an ID.

    Missing records mean only that a record disappeared from these results;
    they are not file deletions. The provider may rewrite or remove history.
    """
    windows = [db.execute("SELECT endpoint, cutoff, complete FROM polls WHERE id=?", (pid,)).fetchone()
               for pid in (before, after)]
    if (before >= after or any(row is None or row[2] != 1 for row in windows)
            or windows[0][:2] != windows[1][:2]):
        raise ProbeError("comparison needs ordered, complete polls with the same endpoint and cutoff")

    def events(pid):
        return {eid: json.loads(fields) for eid, fields in db.execute(
            "SELECT event_id, fields FROM observations WHERE poll_id=?", (pid,))}

    old, new = events(before), events(after)
    added = new.keys() - old.keys()
    disappeared = old.keys() - new.keys()
    changed = Counter()
    modified = 0
    for eid in old.keys() & new.keys():
        # Added decoder fields must not look like a remote history mutation.
        keys = old[eid].keys() & new[eid].keys()
        diff = [key for key in keys if old[eid][key] != new[eid][key]]
        if diff:
            modified += 1
            changed.update(diff)
    return {"before": before, "after": after, "added": len(added),
            "added_types": dict(Counter(new[eid]["event_name"] for eid in added)),
            "disappeared_from_results": len(disappeared), "modified_records": modified,
            "changed_fields": dict(changed)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cookie-file", type=Path, default=Path("target/spike/events/115.cookie"))
    parser.add_argument("--db", type=Path, default=Path("target/spike/events/observations.sqlite"))
    commands = parser.add_subparsers(dest="command", required=True)
    poll = commands.add_parser("sample", help="one bounded read-only traversal")
    poll.add_argument("--endpoint", choices=ENDPOINTS, default="app")
    poll.add_argument("--since", type=int, required=True, help="inclusive Unix second")
    poll.add_argument("--page-size", type=int, default=100)
    poll.add_argument("--max-pages", type=int, default=5)
    marker = commands.add_parser("mark", help="record local operation time before a test")
    marker.add_argument("--channel", choices=("web-api", "app-api", "open-api", "web-ui", "phone"), required=True)
    marker.add_argument("--action", choices=("upload", "mkdir", "rename", "move", "copy", "delete", "restore"), required=True)
    marker.add_argument("--file-id", required=True)
    commands.add_parser("summary", help="print aggregate counts without names or IDs")
    comparison = commands.add_parser("compare", help="compare two complete polls of the same time window")
    comparison.add_argument("--before", type=int, required=True)
    comparison.add_argument("--after", type=int, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    cookie = private_file(args.cookie_file)
    db = open_store(args.db, account_key(cookie))
    try:
        if args.command == "sample":
            if not (1 <= args.page_size <= 1000 and 1 <= args.max_pages <= 100
                    and 0 <= args.since <= int(time.time())):
                raise ProbeError("invalid sampling bounds")
            result = sample(db, Client(cookie, args.endpoint), args.endpoint,
                            args.since, args.page_size, args.max_pages)
        elif args.command == "mark":
            fid = str(number(args.file_id, "file ID"))
            db.execute("INSERT INTO markers(at, channel, action, file_id) VALUES (?, ?, ?, ?)",
                       (time.time(), args.channel, args.action, fid))
            db.commit()
            result = {"marker_recorded": True}
        elif args.command == "compare":
            result = compare(db, args.before, args.after)
        else:
            counts = Counter(EVENT_NAMES.get(row[0], "unknown") for row in
                             db.execute("SELECT event_type FROM observations GROUP BY event_id"))
            result = {"polls": db.execute("SELECT COUNT(*) FROM polls").fetchone()[0],
                      "complete_polls": db.execute("SELECT COUNT(*) FROM polls WHERE complete=1").fetchone()[0],
                      "unique_event_types": dict(counts),
                      "markers": db.execute("SELECT COUNT(*) FROM markers").fetchone()[0]}
        print(json.dumps(result, ensure_ascii=False))
    finally:
        db.close()


if __name__ == "__main__":
    try:
        main()
    except ProbeError as error:
        print("probe: " + str(error), file=sys.stderr)
        sys.exit(1)
    except (OSError, sqlite3.Error):
        print("probe: local storage failure", file=sys.stderr)
        sys.exit(1)
