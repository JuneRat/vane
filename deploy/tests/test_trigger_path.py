import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("trigger", Path(__file__).resolve().parents[1] / "trigger_path.py")
trigger = importlib.util.module_from_spec(spec)
spec.loader.exec_module(trigger)


class TriggerTests(unittest.TestCase):
    def test_directory_contract_and_file_completion_template(self):
        task = "019ef51d-0000-7000-8000-000000000001"
        self.assertEqual(trigger.payload("/Movies/Show/Episode.mkv", task, parent_of_file=True), {"path": "/Movies/Show", "task_id": task})
        for path in ["", "/", "../Movies", "x/../y", "x\\y", "x\nsecret"]:
            with self.assertRaises(ValueError):
                trigger.payload(path, task)
        with self.assertRaises(ValueError):
            trigger.payload("Movies/Show")

    def test_authenticated_post_and_bounded_public_result(self):
        run = "019ef51d-0000-7000-8000-000000000002"
        class Response:
            status = 202
            def __enter__(self): return self
            def __exit__(self, *args): pass
            def read(self, size): return json.dumps({"run_id": run, "secret": "must-not-forward"}).encode()
        class Opener:
            def open(self, request, timeout):
                self.request = request
                return Response()
        opener = Opener()
        result = trigger.send("http://vane.test", "test-secret", {"path": "/Movies/A"}, opener)
        self.assertEqual(result, {"accepted": True, "run_id": run})
        self.assertEqual(opener.request.get_header("Authorization"), "Bearer test-secret")
        self.assertEqual(json.loads(opener.request.data), {"path": "/Movies/A"})
        self.assertIsNone(trigger.NoRedirect().redirect_request(None, None, 307, "", {}, "https://other.test"))
        for base in ["https://user:secret@example.test", "file:///tmp", "http://example.test?secret=x"]:
            with self.assertRaises(ValueError):
                trigger.send(base, "secret", {}, opener)


if __name__ == "__main__":
    unittest.main()
