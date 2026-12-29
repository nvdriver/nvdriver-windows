"""Offline regression tests using archived summaries and in-memory mutations."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
from statistics import median
import tempfile
import unittest

import cuda_suite as cuda
from compare_suite import compare, contracts, load


RESULTS = Path(__file__).resolve().parents[1] / "results" / "2026-12-23"


def add_cuda(doc, gpu="5090", device=hashlib.sha256(bytes(range(16))).hexdigest()):
    """Synthetic scored records only; the summarizer excludes warmups."""
    meta = doc["meta"]
    meta["gpu"] = meta["gpu"].replace("5090", gpu)
    for r in doc["cp"]["runs"]:
        r["gpu"] = meta["gpu"]
    meta["warmup"] = True
    meta.update(umd_sha256="ab" * 32, cuda_sha256="cd" * 32)
    meta["workloads"].extend(cuda.UNITS)
    for name, unit in cuda.UNITS.items():
        work = cuda.N * (32 if name == "fill" else 4)
        runs = []
        for i in range(1, 4):
            first = 10000 * i + int(meta["kmd"].startswith("nvdriver_wddm "))
            times = [first, 100000, 110000, 120000, 130000, 140000, 150000, 160000, 170000]
            runs.append(dict(contracts()[name], tag=f"r{i}", device=device, ns=times,
                             rate=work / median(times)))
        rates = [r["rate"] for r in runs]
        doc[name] = dict(unit=unit, runs=runs, higher_is_better=True,
                         rate=dict(values=rates, median=median(rates), spread_pct=0.0))


class SuitePair(unittest.TestCase):
    def setUp(self):
        self.stock = load(RESULTS / "stock-C.json")
        self.port = load(RESULTS / "nvdriver-I.json")

    def test_scoreboard(self):
        report = compare(self.stock, self.port)
        self.assertEqual(report["scope"], "legacy_four_games")
        self.assertFalse(report["passed"])
        rows = report["metrics"]
        self.assertEqual(len(rows), 10)
        self.assertFalse(any(row["meets_target"] for row in rows.values()))
        self.assertEqual({k for k, row in rows.items() if row["meets_parity"]},
                         {"cp.avg", "cp.low1", "sbedx.low1"})
        self.assertAlmostEqual(rows["sbedx.avg"]["percent_of_stock"], 85.617, places=3)
        self.assertFalse(any(row["repeat"] for row in rows.values()))

    def test_six_workloads(self):
        for name in ("wk", "sn", "sbedx"):
            self.port[name] = deepcopy(self.stock[name])
        for doc in (self.stock, self.port):
            add_cuda(doc, "5070 Ti")
        self.port["cp"]["runs"][0]["comment"] = "extra"
        self.port["fill"]["rate"]["extra"] = 1
        report = compare(self.stock, self.port)
        self.assertEqual(report["scope"], "six_workloads")
        self.assertEqual(len(report["metrics"]), 12)
        self.assertFalse(report["passed"])
        self.assertTrue(all(row["meets_parity"] for row in report["metrics"].values()))
        self.assertNotIn(self.port["fill"]["runs"][0]["device"], json.dumps(report))
        for name, unit in cuda.UNITS.items():
            row = report["metrics"][name + ".rate"]
            self.assertEqual((row["percent_of_stock"], row["unit"]), (100, unit))
            port = deepcopy(self.port)
            for r in port[name]["runs"]:
                r["ns"] = [t * 2 for t in r["ns"]]
                r["rate"] /= 2
            rate = port[name]["rate"]
            rate.update(values=[v / 2 for v in rate["values"]], median=rate["median"] / 2)
            report = compare(self.stock, port)
            self.assertFalse(report["passed"])
            self.assertEqual(report["metrics"][name + ".rate"]["percent_of_stock"], 50)

    def test_matching_wukong_scorecards(self):
        for doc in (self.stock, self.port):
            add_cuda(doc)
        runs = self.port["wk"]["runs"]
        runs[2] = dict(runs[0])
        report = compare(self.stock, self.port)
        self.assertEqual(report["scope"], "six_workloads")
        self.assertAlmostEqual(report["metrics"]["wk.avg"]["percent_of_stock"], 10900 / 122)

    def test_invalid_six(self):
        add_cuda(self.stock)
        with self.assertRaises(ValueError):
            compare(self.stock, self.port)
        for options in (dict(gpu="5070 Ti"), dict(device="ab" * 32),
                        dict(device=hashlib.sha256(bytes(16)).hexdigest())):
            port = deepcopy(self.port)
            add_cuda(port, **options)
            with self.assertRaises(ValueError):
                compare(self.stock, port)
        add_cuda(self.port)
        for mutate in (
            lambda d: d["meta"].pop("warmup"),
            lambda d: d["meta"].update(warmup=False),
            lambda d: d["meta"].update(warmup=1),
            lambda d: d["meta"].update(umd_sha256="ff" * 32),
            lambda d: d["meta"].update(cuda_sha256="ff" * 32),
            lambda d: d["meta"].update(umd_sha256="0" * 64),
            lambda d: d["wk"]["runs"][1].update(low5=500),
            lambda d: d["meta"]["workloads"].append("fill"),
            lambda d: d.pop("dtoh"),
            lambda d: d["dtoh"].update(higher_is_better=False),
            lambda d: d["fill"].update(unit="GB/s"),
            lambda d: d["fill"]["runs"].pop(),
            lambda d: d["wk"]["runs"][1].update(tag="r1"),
            lambda d: d["fill"]["runs"][0].update(tag="warm"),
            lambda d: d["fill"]["runs"][0].update(tag="r2"),
            lambda d: d["fill"]["runs"][0].update(ns=d["fill"]["runs"][1]["ns"]),
            lambda d: d["dtoh"].update(runs=self.stock["dtoh"]["runs"]),
            lambda d: d["fill"]["runs"][0]["ns"].pop(),
            lambda d: d["fill"]["runs"][0]["ns"].__setitem__(0, True),
            lambda d: d["dtoh"]["runs"][2].update(device="ab" * 32),
            lambda d: d["dtoh"]["runs"][2].update(device="ab" * 16),
            lambda d: d["dtoh"]["runs"][2].update(uuid="ab" * 16),
            lambda d: d["dtoh"]["runs"][2].update(batch=True),
            lambda d: d["fill"]["runs"][2].update(verified_sha256="ab" * 32),
            lambda d: d["fill"]["runs"][2].update(ptx_sha256="ab" * 32),
            lambda d: d["fill"]["runs"][2].update(rate=123),
        ):
            with self.subTest(line=mutate.__code__.co_firstlineno):
                port = deepcopy(self.port)
                mutate(port)
                with self.assertRaises(ValueError):
                    compare(self.stock, port)

    def test_threshold_and_repeat_are_independent(self):
        for name in ("wk", "sn", "sbedx"):
            self.port[name] = deepcopy(self.stock[name])
        wk = self.port["wk"]
        for r in wk["runs"]:
            r.update(avg=140, max=160, min=80)
        wk["avg"] = dict(values=[140]*3, median=140, spread_pct=0)
        for values, target, repeat in [([108, 108, 109], False, False),
                                       ([130, 130.79999999999998, 131], False, False),
                                       ([118, 130.8, 131.08], True, False),
                                       ([110, 130.8, 131], True, True)]:
            for i, (run, low) in enumerate(zip(wk["runs"], values)):
                run.update(low5=low, min=80+i)
            wk["low5"] = dict(values=values, median=values[1],
                              spread_pct=(values[2] - values[0]) / values[1] * 100)
            report = compare(self.stock, self.port)
            self.assertFalse(report["passed"])
            row = report["metrics"]["wk.low5"]
            self.assertEqual((row["meets_target"], row["repeat"]), (target, repeat))

    def test_invalid_pairs(self):
        with self.assertRaises(ValueError):
            compare(self.port, self.stock)
        for mutate in (
            lambda d: d["events"].update(app_errors=["crash"]),
            lambda d: d["events"].update(system_display_events=["4101"]),
            lambda d: d["meta"].update(umd="different"),
            lambda d: d["meta"].update(wk_settings_sha256="0" * 64),
            lambda d: d["meta"]["workloads"].pop(),
            lambda d: d["wk"]["runs"].pop(),
            lambda d: d["cp"]["runs"][1].update(preset="Low"),
            lambda d: d["sn"]["runs"][1].update(app="different"),
            lambda d: d["sn"]["runs"][0].update(failed=True),
            lambda d: d["sbedx"]["runs"][0].update(kind="SolarBayVulkanExtreme"),
            lambda d: d["wk"]["runs"][2].update(avg=True),
            lambda d: d["cp"]["runs"][2].update(low1=None),
            lambda d: d["sn"]["runs"][0].update(avg=float("nan")),
            lambda d: d["wk"]["avg"].update(median=999),
        ):
            with self.subTest(line=mutate.__code__.co_firstlineno):
                port = deepcopy(self.port)
                mutate(port)
                with self.assertRaises(ValueError):
                    compare(self.stock, port)

    def test_stale_summary_and_duplicate_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "summary.json"
            path.write_text("{}")
            with self.assertRaises(FileNotFoundError):
                load(path)
            path.with_name("DONE").write_text("FAIL cp r3")
            with self.assertRaises(ValueError):
                load(path)
            path.with_name("DONE").write_text("OK")
            path.write_text('{"wk": {}, "wk": {}}')
            with self.assertRaises(ValueError):
                load(path)
            path.with_name("DONE").unlink()
            renamed = path.with_name("export.json")
            renamed.write_text('{"fill":{}}')
            with self.assertRaises(FileNotFoundError):
                load(renamed)


if __name__ == "__main__":
    unittest.main()
