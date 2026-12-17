"""Offline tests: no CUDA, torch, SGLang or model weights required."""
import json
import math
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import turing_sglang_preflight as probe


class PreflightTests(unittest.TestCase):
    def test_host(self):
        self.assertEqual(probe.host_kind("Linux", "6.6.87-microsoft-standard-WSL2"), "wsl")
        self.assertEqual(probe.host_kind("Linux", "6.8.0-generic"), "linux")
        self.assertEqual(probe.host_kind("Windows", "11"), "windows")

    def test_accuracy_accepts_rounding(self):
        self.assertTrue(probe.accuracy([1.001, 0.0], [1.0, 0.0], True)["passed"])

    def test_accuracy_rejects_wrong_values_and_non_finite(self):
        for values in ([0.9, 0.0], [math.nan, 0.0], [math.inf, 0.0], [1.0], []):
            self.assertFalse(probe.accuracy(values, [1.0, 0.0], True)["passed"])
        self.assertFalse(probe.accuracy([1.0], [1.0], False)["passed"])

    def test_missing_metadata(self):
        with patch.object(probe.metadata, "version", side_effect=probe.metadata.PackageNotFoundError):
            self.assertEqual(probe.installed_versions(), dict.fromkeys(probe.PACKAGES))

    def test_kernel_image_failure(self):
        self.assertEqual(probe.failure_category("CUDA error: no kernel image is available"),
                         "kernel_architecture_error")
        self.assertEqual(probe.failure_category("CUDA out of memory"), "out_of_memory")
        self.assertEqual(probe.failure_category("other failure"), "error")

    def test_worker_parses_only_marker(self):
        response = subprocess.CompletedProcess([], 0, 'noise\nSM75_RESULT={"passed": true, "status": "pass"}\n')
        with patch.object(probe.subprocess, "run", return_value=response) as mocked:
            self.assertTrue(probe.run_worker("torch_attention", 1, 20)["passed"])
            self.assertEqual(mocked.call_args.kwargs["timeout"], 20)
            self.assertIn("1", mocked.call_args.args[0])

    def test_worker_failure_modes(self):
        with patch.object(probe.subprocess, "run", side_effect=subprocess.TimeoutExpired("cmd", 10)):
            self.assertEqual(probe.run_worker("torch_attention", 0, 10)["status"], "timeout")
        for code, stdout, expected in [(2, "", "worker_exit"), (0, "", "invalid_worker_output"),
                                      (0, 'SM75_RESULT={"passed": "true"}', "invalid_worker_output")]:
            with patch.object(probe.subprocess, "run",
                              return_value=subprocess.CompletedProcess([], code, stdout)):
                self.assertEqual(probe.run_worker("torch_attention", 0, 10)["status"], expected)

    def test_stop_on_attention_error(self):
        with patch.object(probe, "run_worker", return_value={"passed": False, "status": "timeout"}) as worker:
            checks = probe.run_checks(0, 20)
            self.assertEqual(worker.call_count, 1)
            self.assertEqual(checks["sgl_rmsnorm"]["status"], "not_run")

    def test_isolate_missing_rmsnorm_image(self):
        with patch.object(probe, "run_worker", side_effect=[
            {"passed": True, "status": "pass"},
            {"passed": False, "status": "kernel_architecture_error"},
            {"passed": True, "status": "pass"},
        ]) as worker:
            checks = probe.run_checks(0, 20)
            self.assertEqual(worker.call_count, 3)
            self.assertFalse(checks["sgl_rmsnorm"]["passed"])
            self.assertTrue(checks["sgl_silu_and_mul"]["passed"])
            self.assertFalse(all(row["passed"] for row in checks.values()))

    def test_inventory_mode_never_starts_worker(self):
        with patch.object(sys, "argv", ["probe"]), patch.object(probe, "run_worker") as worker:
            with patch("builtins.print") as output:
                self.assertEqual(probe.main(), 0)
                report = json.loads(output.call_args.args[0])
                self.assertIsNone(report["operation_checks_passed"])
                self.assertFalse(report["sglang_server_verified"])
            worker.assert_not_called()

    def test_negative_ordinal_is_rejected(self):
        with patch.object(sys, "argv", ["probe", "--device", "-1"]), patch("sys.stderr"):
            with self.assertRaises(SystemExit) as error:
                probe.main()
            self.assertEqual(error.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
