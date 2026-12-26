"""Synthetic PresentMon 2.6.1 recordings. No game or GPU required."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from presentmon import compare, read_window, summarize


class WindowTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def capture(self, ident, ms=10, **kw):
        p = self.root / f"{ident}.csv"
        times = kw.get("times", [ms] * round(15000 / ms))
        t = ident * .01
        rows = ["Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,"
                "PresentFlags,TimeInMs,MsBetweenPresents"]
        for i, interval in enumerate(times):
            t += interval
            rows.append(f"Togges-Win64-Shipping.exe,123,0x1,DXGI,0,0,{t:.4f},{interval}")
        if "mutate" in kw:
            rows[11] = kw["mutate"](rows[11])
        p.write_text("\n".join(rows), encoding="utf-8-sig")
        return p

    def runs(self, offset=1, ms=10):
        return [self.capture(i, ms) for i in range(offset, offset + 3)]

    def test_percentile_and_aliases(self):
        t = [10] * 1470 + [20] * 15
        w = read_window(self.capture(1, times=t), "togges")
        self.assertEqual(w["median_fps"], 100)
        self.assertEqual(w["low_fps"], 50)
        self.assertEqual(w["avg_fps"], 99)
        self.assertEqual(w["max_ms"], 20)
        self.assertEqual(w["frames"], len(t))

    def test_compare_and_spread(self):
        a, b = self.runs(), self.runs(4, 5)
        self.assertEqual(compare("togges", a, b)["relative_fps"], 2)
        b[1] = self.capture(5, 10)
        result = compare("togges", a, b)
        self.assertIsNone(result["relative_fps"])
        self.assertTrue(result["candidate"]["repeat_needed"])

    def test_reject_duplicates_including_reexport(self):
        a = self.runs()
        b = self.runs(4, 5)
        b[1].write_bytes(a[1].read_bytes().replace(b"\n", b"\r\n"))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            compare("togges", a, b)
        with self.assertRaises(ValueError):
            summarize("togges", [a[0], a[1], a[0]])

    def test_integrity(self):
        for before, after in [("123,", "222,"), ("0x1,", "0x2,"), ("DXGI", "D3D9"),
                              ("DXGI,0", "DXGI,1"), ("0,0,", "0,512,"),
                              ("110.0100", "110.0200"), ("Togges", "Other")]:
            with self.subTest(before=before), self.assertRaises(ValueError):
                read_window(self.capture(1, mutate=lambda r: r.replace(before, after)), "togges")
        for scalar in ["0", "-1", "NaN", "inf", "NA", ""]:
            with self.subTest(scalar=scalar), self.assertRaises(ValueError):
                read_window(self.capture(1, mutate=lambda r: r.rsplit(",", 1)[0]+","+scalar), "togges")

    def test_wrong_capture(self):
        with self.assertRaises(ValueError):
            summarize("togges", self.runs()[:2])
        with self.assertRaises(ValueError):
            read_window(self.capture(1, times=[5] * 200), "togges")
        with self.assertRaises(ValueError):
            read_window(self.capture(1), "wobbly")

    def test_interval_one_and_refresh_cluster_are_diagnostic(self):
        for ms, sync in [(10, 1), (16.6, 0)]:
            paths = self.runs(4, ms)
            for p in paths:
                p.write_bytes(p.read_bytes().replace(b"DXGI,0,", f"DXGI,{sync},".encode()))
            result = compare("togges", self.runs(), paths)
            self.assertIsNone(result["relative_fps"])
            self.assertTrue(result["candidate"]["warnings"])
