"""Synthetic file-pair tests. These do not require a game or GPU."""
from dataclasses import replace
import json
from pathlib import Path
import tempfile
import unittest

from compare_cyberpunk import SUITE, compare, read_report


class FrameReports(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.summary = root / "summary.json"
        self.csv = root / "frames.csv"
        self.data = dict(SUITE, gpuName="NVIDIA GeForce RTX 5090", gpuDriverVersion="Nvidia v 62101 [test]",
                         gpuMemory=32187, frameNumber=600, time=60, averageFps=10,
                         minFps=1, maxFps=20)
        self.times = [100] * 590 + [50] * 5 + [150] * 5
        self.write_pair()

    def write_pair(self):
        self.summary.write_text(json.dumps({"RootType": "worldBenchmarkSummary",
                                            "Data": self.data}), encoding="utf-8")
        self.csv.write_text("Frame index, Frame time (ms), unused\n" +
                            "".join(f"{i}, {v}\n" for i, v in enumerate(self.times)),
                            encoding="utf-8-sig")

    def test_percentile_and_median(self):
        self.times = [100] * 588 + [50] * 6 + [150] * 6
        self.write_pair()
        report = read_report(self.summary)
        self.assertEqual(report.median_fps, 10)
        self.assertAlmostEqual(report.low, 1000 / 150)

    def test_per_run_caps_and_non_finite_data(self):
        for key, value in (("verticalSync", True), ("fpsClamp", 60),
                           ("DLSSFrameGenEnabled", True), ("renderWidth", 1280),
                           ("frameNumber", 601), ("averageFps", float("nan"))):
            old = self.data[key]
            self.data[key] = value
            self.write_pair()
            with self.subTest(key=key), self.assertRaises(ValueError):
                read_report(self.summary)
            self.data[key] = old
        for value in (0, -1, float("inf"), float("nan"), 1000):
            self.times[0] = value
            self.write_pair()
            with self.subTest(value=value), self.assertRaises(ValueError):
                read_report(self.summary)

    def test_missing_or_wrong_type(self):
        del self.data["FSR3FrameGenEnabled"]
        self.write_pair()
        with self.assertRaises(ValueError):
            read_report(self.summary)
        self.data["FSR3FrameGenEnabled"] = 0
        self.write_pair()
        with self.assertRaises(ValueError):
            read_report(self.summary)

    def test_missing_index_and_truncation(self):
        csv = self.csv.read_text(encoding="utf-8-sig")
        for changed in (csv.replace("100, 100", "101, 100"), csv[:-12]):
            self.csv.write_text(changed, encoding="utf-8")
            with self.assertRaises(ValueError):
                read_report(self.summary)

    def test_comparison_requires_equal_settings_and_three_distinct_logs(self):
        sample = read_report(self.summary)
        s = [replace(sample, digest=str(i)) for i in range(3)]
        port = dict(sample.adapter, gpuName="NVIDIA GeForce RTX 5090 (nvdriver-windows)",
                    gpuDriverVersion="<UNKNOWN VERSION>")
        p = [replace(sample, digest=str(i + 3), adapter=port) for i in range(3)]
        self.assertEqual(compare(s, p)["relative_fps"], 1)
        with self.assertRaises(ValueError):
            compare(s, p[:2])
        with self.assertRaises(ValueError):
            compare(s, s)
        with self.assertRaises(ValueError):
            compare(s, [p[0], p[1], replace(p[2], settings=dict(p[2].settings, water=0))])
        with self.assertRaises(ValueError):
            compare(s, [p[0], p[1], replace(p[2], adapter=dict(p[2].adapter, gpuMemory=2048))])
        with self.assertRaises(ValueError):
            compare(p, s)
        with self.assertRaises(ValueError):
            compare(s, [replace(r, adapter=sample.adapter) for r in p])
        result = compare(s, [p[0], p[1], replace(p[2], avg=20)])
        self.assertTrue(result["repeat_needed"])
        self.assertIsNone(result["relative_fps"])


if __name__ == "__main__":
    unittest.main()
