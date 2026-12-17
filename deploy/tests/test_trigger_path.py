import contextlib
import importlib.util
import io
import json
from pathlib import Path
import unittest
from unittest.mock import patch
import urllib.error

spec = importlib.util.spec_from_file_location("trigger", Path(__file__).resolve().parents[1] / "trigger_path.py")
trigger = importlib.util.module_from_spec(spec)
spec.loader.exec_module(trigger)
RID = "019ef51d-0000-7000-8000-000000000002"
TASK = "019ef51d-0000-7000-8000-000000000001"


def receipt(state="waiting", **changes):
    result = {"request_id": RID, "run_id": RID, "task_id": TASK, "state": state, "issue": None, "cancel_requested": False}
    result.update(changes)
    return result


class Response:
    def __init__(self, value, status=200):
        self.raw = value if isinstance(value, bytes) else json.dumps(value).encode()
        self.status = status
    def __enter__(self): return self
    def __exit__(self, *args): pass
    def read(self, size): return self.raw[:size]


class Opener:
    def __init__(self, *responses):
        self.responses = iter(responses)
        self.requests = []
    def open(self, request, timeout):
        self.requests.append((request, timeout))
        response = next(self.responses)
        if isinstance(response, Exception):
            raise response
        return response


class Clock:
    now = 0
    def clock(self): return self.now
    def sleep(self, seconds): self.now += seconds


class TriggerTests(unittest.TestCase):
    def test_directory_contract_and_file_completion_template(self):
        self.assertEqual(trigger.payload("/Movies/Show/Episode.mkv", True), {"path": "/Movies/Show"})
        self.assertEqual(trigger.payload("Movies/Show"), {"path": "Movies/Show"})
        for path in ["", "/", "../Movies", "x/../y", "x\\y", "x\nsecret", "x//y", "x/", "/   ", "/".join(["x"] * 65)]:
            with self.subTest(path=path), self.assertRaises(ValueError):
                trigger.payload(path)
        with self.assertRaises(ValueError):
            trigger.payload("Movie.mkv", True)

    def test_submit_uses_scoped_identity_and_saved_key(self):
        opener = Opener(Response(receipt(secret="must-not-forward", directory_id="9223372036854775800"), 202))
        result = trigger.send("http://vane.test/", "test-token", "submit", body={"path": "Movie"}, key="event-1", opener=opener)
        self.assertEqual(result, receipt())
        request, timeout = opener.requests[0]
        self.assertEqual(request.full_url, "http://vane.test/api/v1/library/requests")
        self.assertEqual(request.get_method(), "POST")
        self.assertEqual(request.get_header("Authorization"), "Bearer test-token")
        self.assertEqual(request.get_header("Idempotency-key"), "event-1")
        self.assertEqual(json.loads(request.data), {"path": "Movie"})
        self.assertEqual(timeout, 15)

    def test_query_and_cancel_use_request_id_and_do_not_send_submission(self):
        opener = Opener(Response(receipt()), Response(receipt(cancel_requested=True), 202))
        self.assertEqual(trigger.send("http://vane.test", "token", "show", RID, opener=opener), receipt())
        self.assertTrue(trigger.send("http://vane.test", "token", "cancel", RID, opener=opener)["cancel_requested"])
        self.assertEqual([(r.get_method(), r.full_url, r.data) for r, _ in opener.requests], [
            ("GET", "http://vane.test/api/v1/library/requests/" + RID, None),
            ("POST", "http://vane.test/api/v1/library/requests/" + RID + "/cancel", None),
        ])

    def test_configuration_and_keys_fail_before_network(self):
        opener = Opener()
        for base in ["https://user:secret@example.test", "file:///tmp", "http://example.test?secret=x", "http://example.test/path", "http://example.test:bad", "http://example.test\n"]:
            with self.subTest(base=base), self.assertRaises(ValueError):
                trigger.send(base, "token", "submit", key="key", opener=opener)
        for key in ["", "x" * 129, "has space", "x\n", "中文"]:
            with self.assertRaises(ValueError):
                trigger.send("http://vane.test", "token", "submit", key=key, opener=opener)
        for token in ["", "x\n", "x" * 257]:
            with self.assertRaises(ValueError):
                trigger.send("http://vane.test", token, "show", RID, opener=opener)
        self.assertEqual(opener.requests, [])

    def test_response_bounds_identity_and_state_validation(self):
        invalid = [b"x" * 65537, b"not json", [], receipt(state="new-state"), receipt(state=[]), receipt(issue="secret"), receipt(issue={}), receipt(cancel_requested=1), receipt(request_id=TASK), receipt(run_id=TASK), receipt(task_id="bad")]
        for value in invalid:
            with self.subTest(value=str(value)[:50]), self.assertRaises(ValueError):
                trigger.send("http://vane.test", "token", "show", RID, opener=Opener(Response(value)))
        with self.assertRaises(ValueError):
            trigger.send("http://vane.test", "token", "show", RID, opener=Opener(Response(receipt(), 202)))

    def test_wait_uses_durable_state_before_and_after_run_assignment(self):
        opener = Opener(Response(receipt(run=None)), Response(receipt("running", run={"status": "COMPLETED"})), Response(receipt("succeeded")))
        clock = Clock()
        code, result = trigger.wait("http://vane.test", "token", RID, opener=opener, clock=clock.clock, sleep=clock.sleep)
        self.assertEqual((code, result["state"]), (0, "succeeded"))
        self.assertEqual(len(opener.requests), 3)
        self.assertTrue(all(r.get_method() == "GET" for r, _ in opener.requests))

    def test_wait_outcomes_and_timeout_do_not_cancel(self):
        for state, expected in trigger.EXIT_CODES.items():
            code, result = trigger.wait("http://vane.test", "token", RID, opener=Opener(Response(receipt(state))))
            self.assertEqual((code, result["state"]), (expected, state))
        opener, clock = Opener(Response(receipt())), Clock()
        code, result = trigger.wait("http://vane.test", "token", RID, 0.5, 2, opener, clock.clock, clock.sleep)
        self.assertEqual((code, result["outcome"]), (6, "timed_out"))
        self.assertFalse(result["request"]["cancel_requested"])
        self.assertEqual(len(opener.requests), 1)
        self.assertEqual(opener.requests[0][1], 0.5)

    def test_late_terminal_receipt_is_retained_on_timeout(self):
        for state in trigger.EXIT_CODES:
            for elapsed in (1, 1.2):
                clock = Clock()

                class LateOpener:
                    def open(self, request, timeout):
                        clock.now += elapsed
                        return Response(receipt(state))

                code, result = trigger.wait("http://vane.test", "token", RID, 1,
                                            opener=LateOpener(), clock=clock.clock)
                self.assertEqual((code, result["outcome"], result["request"]["state"]),
                                 (6, "timed_out", state))

    def test_wait_rejects_task_changes_and_classifies_deadline_network_timeout(self):
        clock = Clock()
        opener = Opener(Response(receipt()), Response(receipt("succeeded", task_id=RID)))
        with self.assertRaises(ValueError):
            trigger.wait("http://vane.test", "token", RID, opener=opener, clock=clock.clock, sleep=clock.sleep)
        class TimeoutOpener:
            def open(self, request, timeout):
                clock.now += timeout
                raise urllib.error.URLError(TimeoutError("private upstream details"))
        code, result = trigger.wait("http://vane.test", "token", RID, 1, opener=TimeoutOpener(), clock=clock.clock)
        self.assertEqual((code, result["request"]), (6, None))

    def test_errors_are_bounded_and_retries_keep_the_original_key(self):
        opener = Opener(urllib.error.URLError("private token"), Response(receipt(), 202))
        with self.assertRaises(urllib.error.URLError):
            trigger.send("http://vane.test", "token", "submit", key="original", opener=opener)
        self.assertEqual(trigger.send("http://vane.test", "token", "submit", key="original", opener=opener)["request_id"], RID)
        self.assertEqual([r.get_header("Idempotency-key") for r, _ in opener.requests], ["original", "original"])
        stderr = io.StringIO()
        with patch.dict("os.environ", {"VANE_LIBRARY_TOKEN": "token"}), patch.object(trigger, "send", side_effect=urllib.error.HTTPError("private-url", 409, "private token", {}, None)), contextlib.redirect_stderr(stderr):
            self.assertEqual(trigger.main(["submit", "--path", "Movie", "--idempotency-key", "original"]), 1)
        self.assertEqual(stderr.getvalue(), "request rejected: HTTP 409\n")
        stderr = io.StringIO()
        with patch.dict("os.environ", {"VANE_LIBRARY_TOKEN": "token"}), patch.object(trigger, "send", side_effect=trigger.http.client.BadStatusLine("private upstream response")), contextlib.redirect_stderr(stderr):
            self.assertEqual(trigger.main(["submit", "--path", "Movie", "--idempotency-key", "original"]), 1)
        self.assertNotIn("private upstream response", stderr.getvalue())
        self.assertIsNone(trigger.NoRedirect().redirect_request(None, None, 307, "", {}, "https://other.test"))

    def test_old_flags_and_missing_stable_key_are_rejected(self):
        for args in [["--path", "Movie"], ["submit", "--path", "Movie"], ["submit", "--path", "Movie", "--idempotency-key", "key", "--force"], ["submit", "--path", "Movie", "--idempotency-key", "key", "--task-id", TASK], ["wait", RID, "--wait-secs", "nan"]]:
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                trigger.main(args)
            self.assertEqual(error.exception.code, 2)
        with patch.dict("os.environ", {"VANE_LIBRARY_TOKEN": "", "VANE_WEBHOOK_SECRET": "old-secret"}), contextlib.redirect_stderr(io.StringIO()), patch.object(trigger, "send") as send:
            self.assertEqual(trigger.main(["submit", "--path", "Movie", "--idempotency-key", "key"]), 1)
            send.assert_not_called()


if __name__ == "__main__":
    unittest.main()
