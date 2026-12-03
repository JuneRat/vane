"""Offline protocol and checkpoint tests; never contact a real account."""
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
import urllib.error
from unittest.mock import patch

import open115_events_probe as p


def event(eid, when=100, kind=6, fid="90071992547409931234"):
    return p.normalize_event({"id": eid, "file_id": fid, "type": kind,
                              "update_time": when, "file_name": "private.mkv"})


class Pages:
    def __init__(self, pages):
        self.pages = iter(pages)
        self.offsets = []

    def page(self, offset, limit):
        self.offsets.append(offset)
        page = next(self.pages)
        if isinstance(page, Exception):
            raise page
        return page


class ProbeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "observations.sqlite"
        self.old_umask = os.umask(0o077)
        self.addCleanup(os.umask, self.old_umask)
        self.db = p.open_store(self.path, "account-a")
        self.addCleanup(self.db.close)

    def test_ids_are_lossless_and_secret_fields_are_not_retained(self):
        raw = {"id": 900719925474099312345, "file_id": "90071992547409931234",
               "type": "24", "update_time": "100", "file_name": "private.mkv",
               "pick_code": "SECRET", "url": "SECRET", "Cookie": "SECRET"}
        parsed = p.normalize_event(raw)
        self.assertEqual(parsed["id"], "900719925474099312345")
        self.assertEqual(parsed["file_id"], raw["file_id"])
        self.assertEqual(parsed["event_name"], "file_rename")
        self.assertNotIn("SECRET", json.dumps(parsed))
        self.assertNotIn("private.mkv", json.dumps(parsed))

    def test_invalid_envelopes_and_ids_fail_closed(self):
        for body in ({"state": False, "data": {"list": []}},
                     {"state": True, "code": 99, "error": "SECRET"},
                     {"state": True, "data": []}):
            with self.assertRaises(p.ProbeError) as ctx:
                p.decode_page(body)
            self.assertNotIn("SECRET", str(ctx.exception))
        for value in (True, 1.5, "1e12", "-1", "SECRET", None):
            with self.assertRaises(p.ProbeError):
                event(value)

    def test_credential_file_permissions_symlinks_and_header_injection(self):
        path = Path(self.tmp.name) / "cookie"
        path.write_text("UID=123_A1; CID=x; SEID=y")
        self.assertTrue(p.private_file(path))
        path.chmod(0o644)
        with self.assertRaises(p.ProbeError):
            p.private_file(path)
        path.chmod(0o600)
        link = Path(self.tmp.name) / "link"
        link.symlink_to(path)
        with self.assertRaises(p.ProbeError):
            p.private_file(link)
        path.write_text("UID=123_A1\r\nX-Secret: value")
        with self.assertRaises(p.ProbeError):
            p.private_file(path)

    def test_account_binding_survives_session_rotation(self):
        self.assertEqual(p.account_key("UID=123_A1; CID=a; SEID=b; KID=k"),
                         p.account_key("UID=123_R2; CID=c; SEID=d; KID=e"))
        with self.assertRaises(p.ProbeError):
            p.open_store(self.path, "another-account")
        with self.assertRaisesRegex(p.ProbeError, "KID"):
            p.account_key("UID=123_A1; CID=a; SEID=b")

    def test_database_symlinks_and_shared_permissions_are_rejected(self):
        link = Path(self.tmp.name) / "linked.sqlite"
        link.symlink_to(self.path)
        with self.assertRaises(p.ProbeError):
            p.open_store(link, "account-a")
        self.path.chmod(0o644)
        with self.assertRaises(p.ProbeError):
            p.open_store(self.path, "account-a")

    def test_directory_classification_and_mutable_history_are_retained(self):
        original = event("1", 100, 17)
        renamed = dict(original, name_sha256="changed", parent_id="42")
        p.sample(self.db, Pages([[original], []]), "app", 0)
        p.sample(self.db, Pages([[renamed], []]), "app", 0)
        variants = self.db.execute("SELECT COUNT(DISTINCT fields) FROM observations WHERE event_id='1'").fetchone()[0]
        self.assertEqual(variants, 2)
        raw = {"id": "2", "file_id": "3", "type": 6, "update_time": 100,
               "file_category": 0, "file_type": 0, "available": 1}
        self.assertEqual(p.normalize_event(raw)["file_category"], 0)

    def test_comparison_uses_ids_despite_server_clock_skew_and_tracks_retractions(self):
        p.sample(self.db, Pages([[event("1", 100)], []]), "app", 50)
        # A later observation can contain a new event stamped before local operation time.
        p.sample(self.db, Pages([[event("2", 99, 24)], []]), "app", 50)
        result = p.compare(self.db, 1, 2)
        self.assertEqual(result["added_types"], {"file_rename": 1})
        self.assertEqual(result["disappeared_from_results"], 1)
        p.sample(self.db, Pages([[event("3")]]), "app", 50, 1, 1)
        with self.assertRaises(p.ProbeError):
            p.compare(self.db, 2, 3)
        p.sample(self.db, Pages([[]]), "web", 50)
        with self.assertRaises(p.ProbeError):
            p.compare(self.db, 2, 4)

    def test_same_second_events_and_multiple_events_per_file_are_kept(self):
        client = Pages([[event("20"), event("19")], [event("18"), event("17", 99)]])
        result = p.sample(self.db, client, "app", 100, 2, 3)
        self.assertTrue(result["complete"])
        self.assertEqual(result["events"], 3)
        self.assertEqual(client.offsets, [0, 2])

    def test_short_page_is_not_treated_as_exhaustion(self):
        client = Pages([[event("2")], [event("1", 99)], []])
        result = p.sample(self.db, client, "app", 0, 100, 3)
        self.assertTrue(result["complete"])
        self.assertEqual(client.offsets, [0, 1, 2])

    def test_rate_limit_and_page_limit_do_not_advance_checkpoint(self):
        p.sample(self.db, Pages([[]]), "app", 0)
        initial = self.db.execute("SELECT value FROM settings WHERE key='last_complete:app'").fetchone()
        with self.assertRaises(p.ProbeError):
            p.sample(self.db, Pages([[event("2")], p.ProbeError("upstream HTTP 429")]), "app", 0, 1, 3)
        result = p.sample(self.db, Pages([[event("3")]]), "app", 0, 1, 1)
        self.assertFalse(result["complete"])
        self.assertEqual(initial, self.db.execute("SELECT value FROM settings WHERE key='last_complete:app'").fetchone())
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM observations").fetchone()[0], 2)

    def test_repeated_page_and_reversed_time_are_incomplete(self):
        for pages in ([[event("2")], [event("2")]],
                      [[event("2", 100)], [event("1", 101)]]):
            with self.assertRaises(p.ProbeError):
                p.sample(self.db, Pages(pages), "app", 0, 1, 3)
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM polls WHERE complete=1").fetchone()[0], 0)

    def test_restart_rewinds_and_records_disappeared_delete_without_inventing_restore(self):
        p.sample(self.db, Pages([[event("2", 100, 22)], []]), "app", 0)
        self.db.close()
        self.db = p.open_store(self.path, "account-a")
        self.addCleanup(self.db.close)
        client = Pages([[]])
        p.sample(self.db, client, "app", 0)
        self.assertEqual(client.offsets, [0])
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM observations WHERE event_type=22").fetchone()[0], 1)
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM polls").fetchone()[0], 2)

    def test_offline_http_mock_bounds_and_sanitizes_failures(self):
        class Opener:
            def open(self, req, timeout):
                self.request = req
                return io.BytesIO(json.dumps({"state": True, "data": {"list": []}}).encode())
        opener = Opener()
        self.assertEqual(p.Client("PRIVATE", "app", opener=opener).page(100, 50), [])
        self.assertIn("offset=100", opener.request.full_url)
        self.assertEqual(opener.request.get_header("Cookie"), "PRIVATE")
        with patch.object(opener, "open", side_effect=urllib.error.HTTPError(
                "https://example.invalid/SECRET", 429, "SECRET", {}, None)):
            with self.assertRaisesRegex(p.ProbeError, "upstream HTTP 429") as ctx:
                p.Client("PRIVATE", "app", opener=opener).page(0, 50)
            self.assertNotIn("SECRET", str(ctx.exception))
        self.assertIsNone(p.NoRedirect().redirect_request(None, None, None, None, None, None))

    def test_oversized_and_non_json_http_responses_are_rejected(self):
        class Opener:
            def __init__(self, body):
                self.body = body

            def open(self, *args, **kwargs):
                return io.BytesIO(self.body)
        for body in (b"x" * (p.MAX_BODY + 1), b"SECRET response"):
            with self.assertRaises(p.ProbeError) as ctx:
                p.Client("PRIVATE", "app", opener=Opener(body)).page(0, 1)
            self.assertNotIn("SECRET", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
