#!/usr/bin/env python3
"""Offline tests for tools/verify_onnx_gpu.py (no GPU, no model download needed)."""

from __future__ import annotations

import os
import subprocess
import sys
import unittest
from types import SimpleNamespace

try:
    import verify_onnx_gpu as v
except ImportError as e:  # numpy missing in this interpreter
    raise unittest.SkipTest(f"verify_onnx_gpu needs numpy: {e}") from e

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "verify_onnx_gpu.py")


def adapter(vendor: int, flags: int = 0) -> SimpleNamespace:
    return SimpleNamespace(VendorId=vendor, Flags=flags)


def kernel(name: str, provider: str) -> dict:
    return {"cat": "Node", "name": f"{name}_kernel_time", "args": {"op_name": "Conv", "provider": provider}}


class DmlAdapterTests(unittest.TestCase):
    def test_picks_the_nvidia_adapter_behind_other_gpus(self) -> None:
        adapters = [adapter(0x1002), adapter(0x1002), adapter(0x10DE), adapter(0x1414, flags=0x2)]
        self.assertEqual(v.pick_dml_adapter(adapters, None), 2)

    def test_no_nvidia_adapter_gives_none(self) -> None:
        self.assertIsNone(v.pick_dml_adapter([adapter(0x1002), adapter(0x1414, flags=0x2)], None))

    def test_requested_index_wins_and_is_range_checked(self) -> None:
        adapters = [adapter(0x1002), adapter(0x10DE)]
        self.assertEqual(v.pick_dml_adapter(adapters, 0), 0)
        self.assertIsNone(v.pick_dml_adapter(adapters, 2))


class PlacementTests(unittest.TestCase):
    def test_counts_each_node_once_per_provider(self) -> None:
        events = [
            kernel("conv1", "DmlExecutionProvider"),
            kernel("conv1", "DmlExecutionProvider"),
            kernel("shape", "CPUExecutionProvider"),
            {"cat": "Session", "name": "model_run"},
        ]
        counts = v.node_placement(events)
        self.assertEqual(counts["DmlExecutionProvider"], 1)
        self.assertEqual(counts["CPUExecutionProvider"], 1)

    def test_cpu_only_placement_leaves_the_gpu_at_zero(self) -> None:
        counts = v.node_placement([kernel("conv1", "CPUExecutionProvider"), kernel("fc", "CPUExecutionProvider")])
        self.assertEqual(counts["CUDAExecutionProvider"], 0)


class ArgumentTests(unittest.TestCase):
    def run_script(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, SCRIPT, *args],
            check=False,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def test_non_positive_runs_are_rejected_before_any_work(self) -> None:
        for runs in ("0", "-3"):
            r = self.run_script("--model", "does-not-exist.onnx", "--runs", runs)
            self.assertEqual(r.returncode, 2, r.stderr)
            self.assertIn("--runs must be at least 1", r.stderr)


    def test_directml_runs_without_optional_adapter_flags(self) -> None:
        """`verify_onnx_gpu.py --model m.onnx` (no --dxgi/--require/--dml-adapter) still tests DirectML."""
        import contextlib
        import io
        import types
        from unittest import mock

        import numpy as np

        class Inp:
            name, shape = "x", [1, 4]

        fake_ort = types.SimpleNamespace(
            __version__="fake",
            get_available_providers=lambda: ["DmlExecutionProvider", "CPUExecutionProvider"],
            InferenceSession=lambda *a, **k: types.SimpleNamespace(get_inputs=lambda: [Inp()]),
        )
        out = np.ones((1, 4), np.float32)
        seen = []

        def run_ep(ort, model, providers, feed, runs):
            seen.append(providers[0])
            first = providers[0] if isinstance(providers[0], str) else providers[0][0]
            return out, [first, "CPUExecutionProvider"], 1.0, 1.0, 1.0

        adapters = [adapter(0x1002), adapter(0x10DE)]
        for a in adapters:
            a.Description, a.DeviceId = "fake", 0
        argv = ["verify_onnx_gpu.py", "--model", "m.onnx", "--runs", "2"]
        with mock.patch.dict(sys.modules, {"onnxruntime": fake_ort, "onnx": None}), mock.patch.object(
            v, "dxgi_adapters", return_value=adapters
        ), mock.patch.object(v, "run_ep", side_effect=run_ep), mock.patch.object(
            v, "profile_placement", return_value=v.collections.Counter({"DmlExecutionProvider": 3})
        ), mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()) as buf:
            rc = v.main()
        log = buf.getvalue()
        self.assertIn("[DirectML] adapter 1", log, log)
        self.assertIn(("DmlExecutionProvider", {"device_id": 1}), seen)
        self.assertNotIn("no DXGI adapter list", log)
        self.assertEqual(rc, 0, log)

    def test_cpu_fallback_fails_without_a_profiled_session(self) -> None:
        """A DirectML session that fell back to the CPU fails before a second, profiled session opens."""
        import contextlib
        import io
        import types
        from unittest import mock

        import numpy as np

        class Inp:
            name, shape = "x", [1, 4]

        fake_ort = types.SimpleNamespace(
            __version__="fake",
            get_available_providers=lambda: ["DmlExecutionProvider", "CPUExecutionProvider"],
            InferenceSession=lambda *a, **k: types.SimpleNamespace(get_inputs=lambda: [Inp()]),
        )
        out = np.ones((1, 4), np.float32)

        def run_ep(ort, model, providers, feed, runs):
            return out, ["CPUExecutionProvider"], 1.0, 1.0, 1.0

        adapters = [adapter(0x10DE)]
        for a in adapters:
            a.Description, a.DeviceId = "fake", 0
        argv = ["verify_onnx_gpu.py", "--model", "m.onnx", "--runs", "2"]
        profile = mock.Mock(return_value=v.collections.Counter())
        with mock.patch.dict(sys.modules, {"onnxruntime": fake_ort, "onnx": None}), mock.patch.object(
            v, "dxgi_adapters", return_value=adapters
        ), mock.patch.object(v, "run_ep", side_effect=run_ep), mock.patch.object(
            v, "profile_placement", profile
        ), mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()) as buf:
            rc = v.main()
        log = buf.getvalue()
        self.assertIn("[DirectML] FAIL: session fell back to", log, log)
        profile.assert_not_called()
        self.assertEqual(rc, 1, log)


if __name__ == "__main__":
    unittest.main()
