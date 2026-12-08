import argparse
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "admin_request.py"
SPEC = importlib.util.spec_from_file_location("admin_request", SCRIPT)
admin = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(admin)
TASK = "019ea40d-5810-7000-8000-000000000002"
REQUEST = "019ea40d-5810-7000-8000-000000000001"


def options():
    return argparse.Namespace(task=TASK, idempotency_key="saved-operation-1", mode="FULL",
                              directory="电视剧/新剧", force=True, poll_secs=2, wait_secs=300)


class AdminRequestTest(unittest.TestCase):
    def test_replaying_uses_the_saved_key_and_waits_on_request_id(self):
        calls = []

        def execute(command, **kwargs):
            calls.append(command)
            if "run" in command:
                return subprocess.CompletedProcess(command, 0, json.dumps({
                    "request_id": REQUEST, "task_id": TASK, "run_id": "not-allocated",
                }).encode())
            return subprocess.CompletedProcess(command, 0)

        for _ in range(2):
            self.assertEqual(admin.run(options(), execute), 0)
        self.assertEqual(calls[0], calls[2])
        self.assertEqual(calls[0], admin.ADMIN + [
            "tasks", "run", TASK, "--mode", "FULL", "--idempotency-key", "saved-operation-1",
            "--directory", "电视剧/新剧", "--force",
        ])
        self.assertEqual(calls[1], admin.ADMIN + [
            "requests", "wait", REQUEST, "--task", TASK, "--poll-secs", "2", "--wait-secs", "300",
        ])

    def test_failed_submission_is_neither_retried_nor_waited(self):
        for code in (1, 2):
            calls = []

            def execute(command, **kwargs):
                calls.append(command)
                return subprocess.CompletedProcess(command, code, b"")

            self.assertEqual(admin.run(options(), execute), code)
            self.assertEqual(len(calls), 1)

    def test_wait_exit_codes_pass_through_without_cancel_or_retry(self):
        for code in range(7):
            calls = []

            def execute(command, **kwargs):
                calls.append(command)
                if len(calls) == 1:
                    return subprocess.CompletedProcess(command, 0, json.dumps({
                        "request_id": REQUEST, "task_id": TASK,
                    }).encode())
                return subprocess.CompletedProcess(command, code)

            self.assertEqual(admin.run(options(), execute), code)
            self.assertEqual(len(calls), 2)
            self.assertNotIn("cancel", calls[1])

    def test_invalid_receipts_do_not_start_wait_or_leak_response(self):
        for raw in [b"secret", b"[]", b"null", b"{}", json.dumps({
            "request_id": REQUEST, "task_id": REQUEST, "token": "secret",
        }).encode()]:
            calls = []

            def execute(command, **kwargs):
                calls.append(command)
                return subprocess.CompletedProcess(command, 0, raw)

            error = io.StringIO()
            with contextlib.redirect_stderr(error):
                self.assertEqual(admin.run(options(), execute), 1)
            self.assertEqual(len(calls), 1)
            self.assertNotIn("secret", error.getvalue())

    def test_invalid_wait_options_fail_before_executing_docker(self):
        for flag, value in [("--wait-secs", "0"), ("--poll-secs", "61")]:
            result = subprocess.run([sys.executable, str(SCRIPT), "--task", TASK,
                                     "--idempotency-key", "saved-operation-1", "--mode", "INCREMENTAL",
                                     flag, value], capture_output=True, check=False)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, b"")


if __name__ == "__main__":
    unittest.main()
