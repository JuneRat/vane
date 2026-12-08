import io
import json
from pathlib import Path
import tempfile
import unittest
import urllib.error

import open115_presence_probe as p


class Response(io.BytesIO):
    def __init__(self, status, body):
        super().__init__(body if isinstance(body, bytes) else json.dumps(body).encode())
        self.code = status


class Opener:
    def __init__(self, responses):
        self.responses = list(responses)
        self.requests = []

    def open(self, request, timeout):
        self.requests.append(request)
        response = self.responses.pop(0)
        if isinstance(response, Exception):
            raise response
        return Response(*response)


def account(uid="9007199254740993"):
    return (200, {"state": True, "code": 0, "data": {"user_id": uid}})


class PresenceProbeTests(unittest.TestCase):
    def client(self, responses):
        opener = Opener(responses)
        sleeps = []
        return p.Client("PRIVATE-TOKEN", opener=opener, clock=lambda: 0,
                        sleep=sleeps.append), opener, sleeps

    def test_full_sample_preserves_ids_and_only_exports_allowlisted_facts(self):
        file_id = "18446744073709551615"
        client, opener, sleeps = self.client([
            account(),
            (200, {"state": True, "code": 0, "message": "PRIVATE-MESSAGE",
                   "data": {"file_id": int(file_id), "file_name": "PRIVATE-NAME",
                            "pick_code": "PRIVATE-PICKCODE", "url": "PRIVATE-URL"}}),
            account(), (200, {"state": False, "code": 40140123, "data": []}),
        ])
        report = p.sample(client, [file_id], True)
        self.assertTrue(report["account_stable"])
        self.assertTrue(report["samples"][0]["matching_present_id"])
        self.assertEqual(report["samples"][0]["file_id"], file_id)
        self.assertEqual(report["invalid_token_control"]["code"], 40140123)
        self.assertFalse(report["missing_semantics_verified"])
        self.assertNotIn("PRIVATE", json.dumps(report))
        self.assertEqual(len(opener.requests), 4)
        for request in opener.requests:
            self.assertEqual(request.get_method(), "GET")
            self.assertIsNone(request.data)
            self.assertIsNone(request.get_header("Cookie"))
            self.assertTrue(request.full_url.startswith(p.BASE + "/open/"))
        self.assertEqual(opener.requests[1].get_header("Authorization"), "Bearer PRIVATE-TOKEN")
        self.assertIn("file_id=" + file_id, opener.requests[1].full_url)
        self.assertEqual(opener.requests[-1].get_header("Authorization"),
                         "Bearer vane-intentionally-invalid-token")
        self.assertEqual(sleeps, [5.1, 5.1, 5.1])

    def test_live_negative_shapes_never_claim_missing_or_presence(self):
        for status, body in [
            (200, {"state": False, "code": 430004, "data": []}),
            (200, {"state": True, "code": 0, "data": []}),
            (404, {"state": True, "data": {"file_id": "42"}}),
            (200, {"state": True, "data": {"file_id": "43"}}),
            (200, {"state": True, "code": 430004, "errno": 0,
                   "data": {"file_id": "42"}}),
            (200, {"state": True, "data": {"file_id": 42.0}}),
        ]:
            with self.subTest(status=status, body=body):
                client, _, _ = self.client([account(), (status, body), account()])
                report = p.sample(client, ["42"])
                self.assertFalse(report["samples"][0]["matching_present_id"])
                self.assertFalse(report["missing_semantics_verified"])

    def test_bad_input_sends_zero_requests(self):
        for ids in [[], ["42"] * 2, ["0"], ["01"], ["-1"], ["1.0"],
                    ["18446744073709551616"], ["secret\nheader"],
                    [str(i) for i in range(1, 18)]]:
            client, opener, _ = self.client([])
            with self.subTest(ids=ids), self.assertRaises(p.ProbeError):
                p.sample(client, ids)
            self.assertEqual(opener.requests, [])

    def test_missing_or_changed_account_identity_aborts(self):
        for responses in [
            [(200, {"state": False, "code": 40140125})],
            [(200, {"state": True, "data": {"user_id": True}})],
            [account(), (200, {"state": True, "data": {"file_id": "42"}}),
             account("999")],
        ]:
            client, _, _ = self.client(responses)
            with self.assertRaises(p.ProbeError):
                p.sample(client, ["42"])

    def test_auth_and_rate_failures_stop_without_retry_or_refresh(self):
        for status, body in [
            (200, {"state": False, "code": 40140125}),
            (200, {"state": False, "code": 40140123}),
            (200, {"state": False, "errno": 40140125}),
            (401, {"state": False}), (403, {"state": False}),
            (429, b"PRIVATE response"), (503, b"PRIVATE response"),
        ]:
            client, opener, _ = self.client([account(), (status, body)])
            with self.assertRaises(p.ProbeError) as context:
                p.sample(client, ["42", "43"])
            self.assertEqual(len(opener.requests), 2)
            self.assertNotIn("PRIVATE", str(context.exception))

    def test_http_errors_are_bounded_and_do_not_leak_redirect_targets(self):
        client, _, _ = self.client([
            urllib.error.HTTPError("https://PRIVATE", 404, "PRIVATE", {},
                                   io.BytesIO(b'{"state":false,"code":430004}')),
        ])
        status, body = client.get("/open/folder/get_info", [("file_id", "42")])
        self.assertEqual((status, body["code"]), (404, 430004))
        self.assertIsNone(p.NoRedirect().redirect_request(None, None, None, None, None, None))
        for response in [
            (200, b"x" * (p.MAX_BODY + 1)), (200, b"PRIVATE not JSON"),
            urllib.error.URLError("PRIVATE transport details"),
            urllib.error.HTTPError("https://PRIVATE", 302, "PRIVATE", {},
                                   io.BytesIO(b"PRIVATE redirect")),
        ]:
            client, opener, _ = self.client([response])
            with self.assertRaises(p.ProbeError) as context:
                client.get("/open/folder/get_info", [("file_id", "42")])
            self.assertNotIn("PRIVATE", str(context.exception))
            self.assertEqual(len(opener.requests), 1)

    def test_unsupported_endpoint_is_rejected_before_network(self):
        client, opener, _ = self.client([])
        with self.assertRaises(p.ProbeError):
            client.get("/open/ufile/delete")
        self.assertEqual(opener.requests, [])

    def test_private_credential_rules_are_used(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "access.token"
            path.write_text("PRIVATE-TOKEN\n")
            path.chmod(0o600)
            self.assertEqual(p.private_file(path), "PRIVATE-TOKEN")
            path.chmod(0o644)
            with self.assertRaises(p.ProbeError):
                p.private_file(path)
            path.chmod(0o600)
            link = Path(directory) / "link"
            link.symlink_to(path)
            with self.assertRaises(p.ProbeError):
                p.private_file(link)


if __name__ == "__main__":
    unittest.main()
