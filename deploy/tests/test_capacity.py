import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import capacity


class CapacityRunnerTests(unittest.TestCase):
    def test_existing_report_fails_before_starting_docker(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "existing.json"
            report.write_text("keep")
            with patch("sys.argv", ["capacity", "--report", str(report)]), \
                    patch.object(capacity, "docker") as docker, \
                    contextlib.redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit):
                capacity.main()
            docker.assert_not_called()
            self.assertEqual(report.read_text(), "keep")

    def test_precondition_failure_removes_only_the_created_container(self):
        calls = []

        def docker(*args):
            calls.append(args)
            if args[0] == "port":
                raise RuntimeError("port unavailable")
            return "owned-id"

        with tempfile.TemporaryDirectory() as directory:
            with patch("sys.argv", ["capacity", "--report", str(Path(directory) / "result.json")]), \
                    patch.object(capacity, "docker", side_effect=docker), \
                    self.assertRaisesRegex(RuntimeError, "port unavailable"):
                capacity.main()
        name = calls[0][calls[0].index("--name") + 1]
        self.assertTrue(name.startswith("vane-capacity-"))
        self.assertEqual(calls[-1], ("rm", "--force", "--volumes", name))

    def test_failed_test_keeps_exit_code_and_resource_evidence(self):
        process = Mock(returncode=101)
        process.poll.return_value = 101

        def docker(*args):
            return "127.0.0.1:45678" if args[0] == "port" else "owned-id"

        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "result.json"
            with patch("sys.argv", ["capacity", "--report", str(report)]), \
                    patch.object(capacity, "docker", side_effect=docker), \
                    patch.object(capacity.subprocess, "run", return_value=Mock(returncode=0)), \
                    patch.object(capacity.subprocess, "Popen", return_value=process) as launch, \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(capacity.main(), 101)
            evidence = json.loads(report.with_suffix(".postgres.json").read_text())
            self.assertEqual(evidence["exit_code"], 101)
            self.assertEqual(launch.call_args.kwargs["env"]["VANE_TEST_DATABASE_URL"],
                             "postgres://fixture@127.0.0.1:45678/capacity")
            self.assertIn("--release", launch.call_args.args[0])

    def test_preparation_profile_requires_explicit_flag(self):
        process = Mock(returncode=0)
        process.poll.return_value = 0

        def docker(*args):
            return "127.0.0.1:45678" if args[0] == "port" else "owned-id"

        for profile, full in ((False, False), (True, False), (False, True)):
            with self.subTest(profile=profile, full=full), tempfile.TemporaryDirectory() as directory:
                arguments = ["capacity", "--report", str(Path(directory) / "result.json")]
                if profile:
                    arguments.append("--profile-preparation")
                if full:
                    arguments.append("--full-window")
                with patch("sys.argv", arguments), \
                        patch.dict(capacity.os.environ, {"VANE_CAPACITY_PROFILE_PREPARATION": "1"}), \
                        patch.object(capacity, "docker", side_effect=docker), \
                        patch.object(capacity.subprocess, "run", return_value=Mock(returncode=0)), \
                        patch.object(capacity.subprocess, "Popen", return_value=process) as launch, \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(capacity.main(), 0)
                environment = launch.call_args.kwargs["env"]
                self.assertEqual(environment.get("VANE_CAPACITY_PROFILE_PREPARATION"), "1" if profile else None)
                self.assertEqual(environment.get("VANE_CAPACITY_FULL_WINDOW"), "1" if full else None)


if __name__ == "__main__":
    unittest.main()
