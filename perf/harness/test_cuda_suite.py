"""Synthetic timings and host memory only; never load the Windows CUDA library."""
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

import cuda_suite as cuda

HERE = Path(__file__).resolve().parent
DEVICE = hashlib.sha256(bytes(range(16))).hexdigest()


class CudaSuite(unittest.TestCase):
    def test_timing_and_readback(self):
        host = C.create_string_buffer(4)
        reference = b"\x07\0\0\0"
        for test, batch in cuda.BATCH.items():
            launch = Mock()
            clock = [0, 999] + [0, 10] * cuda.SAMPLES
            with patch.object(cuda, "perf_counter_ns", side_effect=clock):
                times = cuda.measure(test, Mock(), launch, Mock(), lambda: setattr(host, "raw", reference),
                                     host, reference)
            self.assertEqual(times, [10] * cuda.SAMPLES)
            self.assertEqual(launch.call_count, batch * (cuda.SAMPLES + 1))
            with self.assertRaisesRegex(ValueError, "readback mismatch"):
                cuda.measure(test, Mock(), launch, Mock(), Mock(), host, reference)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.stock, self.nv = (Path(tmp.name) / k for k in ("stock", "nv"))
        ptx = cuda.kernel()
        self.assertIn(b".entry fill(", ptx)
        digest = hashlib.sha256(cuda.expected()).hexdigest()
        for directory, driver in ((self.stock, "nvlddmkm"), (self.nv, "nvdriver_wddm")):
            directory.mkdir()
            (directory / "DONE").write_text("OK\n")
            (directory / "log.txt").write_text("12:00:00 SUITE DONE\n")
            (directory / "events.json").write_text(json.dumps(dict(system_display_events=[], app_errors=[], logonui=0)))
            meta = dict(workloads=["fill", "dtoh"], warmup=True, reps=3, kmd=driver + " fixture",
                        os="fixture", hags=2, power_plan="fixture")
            (directory / "meta.json").write_text(json.dumps(meta), encoding="utf-8-sig")
            for test, batch in cuda.BATCH.items():
                center = 120000 if directory == self.stock else 100000
                for tag, t in zip(("warm", "r1", "r2", "r3"), (1, center + 10, center, center - 10)):
                    run = dict(test=test, tag=tag, batch=batch, elements=cuda.N, device=DEVICE,
                               ptx_sha256=hashlib.sha256(ptx).hexdigest(), verified_sha256=digest,
                               ns=[t] * (cuda.SAMPLES - 1) + [999999])
                    (directory / f"{test}_{tag}.json").write_text(json.dumps(run))
                    (directory / f"{test}_{tag}.err").touch()

    def summarize(self, ok=True, directory=None):
        directory = directory or self.nv
        args = [sys.executable, "-B", str(HERE / "summarize_suite.py"), str(directory)]
        summary = directory / "summary.json"
        previous = summary.read_bytes() if summary.exists() else None
        proc = subprocess.run(args, capture_output=True, text=True, timeout=20)
        self.assertEqual(proc.returncode == 0, ok, proc.stderr)
        if not ok:
            self.assertEqual(summary.read_bytes() if summary.exists() else None, previous)
        if ok:
            return json.loads(summary.read_bytes())

    def test_medians_units_and_direction(self):
        out = self.summarize()
        for test, unit, work in (("fill", "Gelem/s", 32), ("dtoh", "GB/s", 4)):
            self.assertEqual(out[test]["unit"], unit)
            self.assertEqual(out[test]["rate"]["median"], cuda.N * work / 100000)
            self.assertEqual([r["tag"] for r in out[test]["runs"]], ["r1", "r2", "r3"])
            self.assertNotIn("pct_stock", out[test])
            self.assertNotIn("uuid", json.dumps(out[test]))
            self.assertTrue(out[test]["higher_is_better"])

    def add_games(self, directory, archive, fps):
        """Synthetic raw reports; only the adapter and environment metadata are historical."""
        old = json.loads((HERE.parent / "results/2026-12-23" / archive).read_bytes())
        meta = old["meta"]
        meta.update(umd_sha256="ab" * 32, cuda_sha256="cd" * 32)
        meta.update(label=directory.name, warmup=True, workloads=meta["workloads"] + ["fill", "dtoh"])
        (directory / "meta.json").write_text(json.dumps(meta))
        (directory / "events.json").write_text(json.dumps(old["events"]))
        wk = []
        for tag, speed in zip(("warm", "r1", "r2", "r3"), (fps - 2, fps - 1, fps, fps + 1)):
            frames = speed * 60
            data = dict(averageFps=speed, minFps=speed-5, maxFps=speed+5, frameNumber=frames,
                        time=60, presetName="High", FSR2Enabled=True, renderWidth=1920, renderHeight=1080,
                        gpuName=meta["gpu"], gpuDriverVersion="synthetic", gpuMemory=30000)
            (directory / f"cp_{tag}.json").write_text(json.dumps(dict(Data=data)))
            (directory / f"cp_{tag}-frames.csv").write_text("Frame index,Frame time (ms)\n" +
                "".join(f"{i},{1000 / speed}\n" for i in range(frames)))
            (directory / f"wk_{tag}-result.png").write_bytes(b"synthetic placeholder")
            if tag != "warm":
                wk.append(dict(avg=speed, min=speed-15, max=speed+5, low5=speed-10))
            for name, kind in (("sn", "SteelNomadDx12"), ("sbedx", "SolarBayDX12Extreme")):
                with zipfile.ZipFile(directory / f"{name}_{tag}.3dmark-result", "w") as z:
                    z.writestr("Result.xml", f"<{kind}3DMarkScore>{speed*100}</{kind}3DMarkScore>"
                               f"<{kind}GraphicsTest>{speed}</{kind}GraphicsTest>")
                    z.writestr("Arielle.xml", "<name>application_version</name><value>synthetic</value>")
                    z.writestr("RawMonitoringData.json", json.dumps(
                        {"BM/FPSTimes:E": [i / speed for i in range(frames)]}))
        (directory / "wk_manual.json").write_text(json.dumps(wk))

    def test_synthetic_six_end_to_end(self):
        self.add_games(self.stock, "stock-C.json", 50)
        self.add_games(self.nv, "nvdriver-I.json", 65)
        self.summarize(directory=self.stock)
        self.summarize()
        args = [sys.executable, "-B", str(HERE / "compare_suite.py"),
                str(self.stock / "summary.json"), str(self.nv / "summary.json")]
        for expected in (0, 1):
            if expected:
                path = self.nv / "dtoh_r2.json"
                run = json.loads(path.read_bytes())
                run["ns"] = [t + 1 for t in run["ns"]]
                path.write_text(json.dumps(run))
                proc = subprocess.run(args, capture_output=True, timeout=20)
                self.assertEqual(proc.returncode, 2, proc.stderr)
                (self.nv / "summary.json").rename(self.nv / "previous.json")
                self.summarize()
            proc = subprocess.run(args, capture_output=True, text=True, timeout=20)
            self.assertEqual(proc.returncode, expected, proc.stderr)
            self.assertNotIn(DEVICE, proc.stdout)
            report = json.loads(proc.stdout)
            self.assertEqual(report["passed"], expected == 0)
            self.assertEqual(len(report["metrics"]), 12)
            self.assertEqual(report["metrics"]["fill.rate"]["percent_of_stock"], 120)
            row = report["metrics"]["dtoh.rate"]
            self.assertTrue(row["meets_parity"])
            self.assertEqual(row["meets_target"], expected == 0)
        (self.stock / "DONE").write_text("FAIL dtoh r3")
        proc = subprocess.run(args, capture_output=True, text=True, timeout=20)
        self.assertEqual(proc.returncode, 2)
        self.assertFalse(proc.stdout)

    def test_invalid_evidence(self):
        path = self.nv / "fill_warm.json"
        run = json.loads(path.read_bytes())
        for bad in (dict(verified_sha256="bad"), dict(ns=[0] * cuda.SAMPLES), dict(ns=[1]),
                     dict(uuid="cd" * 16), dict(UUID="cd" * 16), dict(ns=[20_000_000_000]*9),
                     dict(tag="r1"), dict(batch=1), dict(failed=True),
                    dict(device=cuda.ZERO_DEVICE), dict(device="cd" * 32)):
            path.write_text(json.dumps(dict(run, **bad)))
            self.summarize(ok=False)
        path.write_text('{"tag":"other",' + json.dumps(run)[1:])
        self.summarize(ok=False)
        path.unlink()
        self.summarize(ok=False)

    def test_quick_check_is_not_comparable(self):
        path = self.nv / "meta.json"
        path.write_text(json.dumps(dict(json.loads(path.read_bytes()), warmup=False, reps=1)))
        self.summarize(ok=False)
        for test in cuda.UNITS:
            for tag in ("warm", "r2", "r3"):
                (self.nv / f"{test}_{tag}.json").unlink()
                (self.nv / f"{test}_{tag}.err").unlink()
        self.assertNotIn("pct_stock", self.summarize()["fill"])

    def test_failed_stock(self):
        self.summarize(directory=self.stock)
        (self.stock / "DONE").write_text("FAIL dtoh r3")
        self.summarize(ok=False, directory=self.stock)

    def test_incomplete_game_evidence(self):
        self.add_games(self.nv, "nvdriver-I.json", 65)
        for name in ("wk_r3-result.png", "sn_warm.3dmark-result", "cp_r1-frames.csv"):
            path = self.nv / name
            data = path.read_bytes()
            path.write_bytes(data.rsplit(b"\n", 2)[0] if name.endswith(".csv") else b"")
            self.summarize(ok=False)
            path.write_bytes(data)

    def test_display_error(self):
        (self.nv / "events.json").write_text('{"system_display_events":["4101"]}')
        self.summarize(ok=False)

    def test_legacy_suite_without_cuda(self):
        (self.nv / "meta.json").write_text("{}")
        for path in self.nv.glob("*_*.*"):
            path.unlink()
        out = self.summarize()
        self.assertNotIn("fill", out)
        self.assertNotIn("dtoh", out)

    def test_existing_summary_preserved(self):
        path = self.nv / "summary.json"
        path.write_text('{"dir":"nv","reps":3,"notes":"mine"}')
        self.summarize(ok=False)
        path.rename(self.nv / "notes.json")
        self.summarize()
        self.summarize()
        (self.nv / "dtoh_r1.err").write_text("warning")
        self.summarize(ok=False)

    def test_unclean_log(self):
        for text in ("", "12:01:00 SUITE FAILED\n12:01:01 SUITE DONE", "12:01:01 SUITE DONE\nmore"):
            (self.nv / "log.txt").write_text(text)
            self.summarize(ok=False)

    @unittest.skipUnless(shutil.which("pwsh") or os.name == "nt", "PowerShell unavailable")
    def test_runner_offline(self):
        # Parse everything; execute only the config, CUDA subprocess and dispatch/event code.
        source = (HERE / "paired_suite.ps1").read_text()
        stub = self.nv / "cuda_suite.py"
        stub.write_text("import json, sys\nprint(json.dumps(dict(test=sys.argv[1],tag=sys.argv[2],ns=[1]*9)))\n")
        script = self.nv / "mock.ps1"
        script.write_text(r"""
$ErrorActionPreference = 'Stop'
$errors = $null
$null = [Management.Automation.Language.Parser]::ParseFile($args[0], [ref]$null, [ref]$errors)
if ($errors.Count) { throw $errors[0] }
$Config = $args[1]; $OutRoot = $PSScriptRoot; $pythonPath = $args[2]
function Get-Command { [pscustomobject]@{Source=$pythonPath} }
function Get-Process {}
function Stop-Process { throw 'unexpected cleanup' }
function Get-WinEvent {
  if ($label -eq 'dirty') {
    [pscustomobject]@{Id=4101; TimeCreated=Get-Date; ProviderName='Display'; Message='python.exe secret'}
  }
}
function Start-Sleep {}
function Slots { 'mock' }
function Preflight {
  $paths = @('C:\Windows\Test\nvldumdx.dll') * 4
  if (-not (Valid-Umd $paths)) { throw 'valid UMD rejected' }
  $paths[3] = 'C:\Windows\Other\nvldumdx.dll'
  if (Valid-Umd $paths) { throw 'mixed UMD accepted' }
}
""" + source[source.index("$cfg = Get-Content"):source.index("# What a failed workload")]
                          + source[source.index("function Valid-Umd"):])
        config = self.nv / "config.json"
        for label, warmup, expected in (("quick", False, 0), ("full", True, 0), ("CON", False, 1),
                                        ("dirty", False, 1), ("bad", False, 1)):
            config.write_text(json.dumps(dict(label=label, workloads=["fill", "dtoh"], reps=1, warmup=warmup)))
            if label == "bad":
                stub.write_text("import sys\nsys.exit(1)\n")
            proc = subprocess.run([shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive",
                                   "-File", str(script), str(HERE / "paired_suite.ps1"), str(config), sys.executable],
                                  capture_output=True, text=True, timeout=20)
            self.assertEqual(proc.returncode, expected, proc.stderr)
            out = self.nv / label
            if not expected:
                self.assertEqual((out / "DONE").read_text().strip(), "OK")
                self.assertTrue((out / "dtoh_r1.json").exists())
                self.assertEqual((out / "fill_warm.json").exists(), warmup)
                self.assertEqual(json.loads((out / "events.json").read_bytes())["app_errors"], [])
            elif label == "bad":
                self.assertFalse((out / "dtoh_r1.err").exists())
                self.assertIn("FAIL fill r1", (out / "DONE").read_text())
            elif label == "dirty":
                self.assertIn("FAIL Unclean", (out / "DONE").read_text())
                self.assertNotIn(b"secret", (out / "events.json").read_bytes())
