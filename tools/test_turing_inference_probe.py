"""Pure-Python tests for the RTX 2070 probe; do not require a CUDA GPU."""
import unittest
import re
from pathlib import Path
from unittest.mock import patch
import subprocess

from turing_inference_probe import (
    RTX2070_IDS, is_rtx2070, parse_inventory, pci_device_id, run_compute_worker,
)


class TuringInferenceProbeTests(unittest.TestCase):
    def test_known_ids(self):
        for device_id in RTX2070_IDS:
            with self.subTest(device_id=device_id):
                self.assertEqual(pci_device_id(f"0x{device_id.lower()}10de"), device_id)

    def test_driver_package_and_admission_tables_match(self):
        root = Path(__file__).resolve().parents[1]
        rust = (root / "src/nvidia/src/hardware.rs").read_text(encoding="utf-8")
        inf = (root / "packaging/inf/nvdriver_wddm.inf").read_text(encoding="utf-8")
        for device_id in RTX2070_IDS:
            with self.subTest(device_id=device_id):
                self.assertEqual(len(re.findall(
                    rf'p\(\s*0x{device_id.lower()},\s*"NVIDIA GeForce RTX 2070",\s*'
                    r'ArchFamily::Turing,\s*Route::BothGsp,\s*\)', rust
                )), 1)
                self.assertEqual(len(re.findall(
                    rf'^%NV_RTX2070_DESC%\s*=\s*NvDriver_WDDM_Install, '
                    rf'PCI\\VEN_10DE&DEV_{device_id}$', inf, re.MULTILINE
                )), 1)
        self.assertEqual(len(re.findall(r'^NV_RTX2070_DESC\s*=', inf, re.MULTILINE)), 1)

    def test_tu106_rtx2060_siblings_match_package(self):
        root = Path(__file__).resolve().parents[1]
        rust = (root / "src/nvidia/src/hardware.rs").read_text(encoding="utf-8")
        inf = (root / "packaging/inf/nvdriver_wddm.inf").read_text(encoding="utf-8")
        for ids, model, label in (
            (("1F03", "1F08", "1F11", "1F12", "1F15", "1F51", "1F55"),
             "NVIDIA GeForce RTX 2060", "NV_RTX2060_DESC"),
            (("1F06", "1F42", "1F47"),
             "NVIDIA GeForce RTX 2060 SUPER", "NV_RTX2060SUPER_DESC"),
        ):
            for device_id in ids:
                with self.subTest(device_id=device_id):
                    self.assertEqual(len(re.findall(
                        rf'p\(\s*0x{device_id.lower()},\s*"{model}",\s*'
                        r'ArchFamily::Turing,\s*Route::BothGsp,\s*\)', rust
                    )), 1)
                    self.assertEqual(len(re.findall(
                        rf'^%{label}%\s*=\s*NvDriver_WDDM_Install, '
                        rf'PCI\\VEN_10DE&DEV_{device_id}$', inf, re.MULTILINE
                    )), 1)
                    self.assertNotIn(device_id, RTX2070_IDS)
            self.assertEqual(len(re.findall(rf'^{label}\s*=', inf, re.MULTILINE)), 1)

    def test_wrong_vendor_and_malformed(self):
        for value in ("0x1F101002", "1F10", "", "0x10DE1F10"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                pci_device_id(value)

    def test_multi_gpu_inventory_and_quoted_name(self):
        rows = parse_inventory(
            '0, "NVIDIA GeForce RTX 2070, Mobile", 00000000:01:00.0, 0x1F1010DE, 580.00, 8192\n'
            '1, NVIDIA GeForce RTX 5090, 00000000:02:00.0, 0x2B8510DE, 580.00, 32768\n'
        )
        self.assertTrue(rows[0]["rtx2070_candidate"])
        self.assertFalse(rows[1]["rtx2070_candidate"])
        self.assertEqual(rows[0]["device_id"], "1F10")
        self.assertEqual(rows[0]["memory.total"], "8192")

    def test_invalid_inventory_does_not_silently_pass(self):
        with self.assertRaises(ValueError):
            parse_inventory("0, NVIDIA GeForce RTX 2070")

    def test_cuda_target_requires_name_and_compute_capability(self):
        self.assertTrue(is_rtx2070("NVIDIA GeForce RTX 2070 with Max-Q Design", (7, 5)))
        self.assertFalse(is_rtx2070("NVIDIA GeForce RTX 2070 SUPER", (7, 5)))
        self.assertFalse(is_rtx2070("NVIDIA GeForce RTX 2070", (8, 6)))
        self.assertFalse(is_rtx2070("NVIDIA GeForce RTX 2060", (7, 5)))

    @patch("turing_inference_probe.subprocess.run")
    def test_worker_forwards_explicit_device_and_timeout(self, run):
        run.return_value = subprocess.CompletedProcess([], 0, stdout='{"passed": true}')
        self.assertEqual(run_compute_worker(2, 45), {"passed": True})
        args, kwargs = run.call_args
        self.assertEqual(args[0][-2:], ["--device", "2"])
        self.assertEqual(kwargs["timeout"], 45)
        self.assertTrue(kwargs["check"])


if __name__ == "__main__":
    unittest.main()
