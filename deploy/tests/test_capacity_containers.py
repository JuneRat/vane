import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import capacity_containers as runner


class ContainerCapacityTests(unittest.TestCase):
    def test_units_and_invalid_memory(self):
        self.assertEqual(runner.memory_bytes("1.5GiB"), 1610612736)
        self.assertEqual(runner.memory_bytes("2MiB"), 2097152)
        self.assertEqual(runner.memory_bytes("50MB"), 50000000)
        with self.assertRaises(ValueError):
            runner.memory_bytes("unknown")

    def test_requires_fixed_image_before_docker(self):
        with patch("sys.argv", ["capacity", "--image", "vane:mutable", "--report", "/tmp/unused.json"]), \
                patch.object(runner, "docker") as docker, contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit):
            runner.main()
        docker.assert_not_called()

    def test_partial_start_cleans_only_owned_resources(self):
        calls = []

        def docker(*args):
            calls.append(args)
            if args[0] == "run":
                raise RuntimeError("cannot start database")
            return "owned"

        with tempfile.TemporaryDirectory() as directory:
            with patch("sys.argv", ["capacity", "--image", "sha256:" + "a"*64, "--report", str(Path(directory)/"r.json")]), \
                    patch.object(runner, "docker", side_effect=docker), \
                    self.assertRaisesRegex(RuntimeError, "cannot start"):
                runner.main()
        name = calls[0][-1]
        self.assertTrue(name.startswith("vane-full-window-"))
        self.assertEqual(calls[-1], ("network", "rm", name))

    def test_failed_experiment_preserves_code_and_same_batch_memory(self):
        running = iter(["true", "false"])

        def docker(*args):
            if args[0] == "inspect":
                return {"{{.State.Running}}": lambda: next(running), "{{.State.ExitCode}}": lambda: "101",
                        "{{.State.OOMKilled}}": lambda: "false"}[args[2]]()
            if args[0] == "stats":
                return '\n'.join(json.dumps({"MemUsage": v}) for v in ["100MiB / 1GiB", "500MiB / 3GiB"])
            return "owned"

        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory)/"r.json"
            with patch("sys.argv", ["capacity", "--image", "sha256:"+"a"*64, "--report", str(report)]), \
                    patch.object(runner, "docker", side_effect=docker), \
                    patch.object(runner.subprocess, "run", return_value=Mock(returncode=0)), \
                    patch.object(runner.time, "sleep"), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(runner.main(), 101)
            evidence = json.loads(report.with_suffix(".containers.json").read_text())
            self.assertEqual(evidence["exit_code"], 101)
            self.assertEqual(evidence["peak_combined_working_set_bytes"], 600*1024**2)
            self.assertFalse(evidence["budget_passed"])
            self.assertFalse(report.exists())


if __name__ == "__main__":
    unittest.main()
