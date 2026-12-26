"""Gate two summarize_suite.py exports: compare_suite.py STOCK.json NVDRIVER.json.

Exit 0: all six workloads stable and every median >= 120% of stock;
1: legacy scope, below target or repeat needed;
2: invalid pair. Spread is descriptive, not a confidence interval. Archived
exports rely on the summarizer's DONE check. Verify the same machine, warmups,
manual Wukong readings and raw CP reports (compare_cyberpunk.py) separately:
the summaries cannot establish those facts.
"""
import argparse
from functools import lru_cache
from fractions import Fraction
import json
import math
from pathlib import Path
import re
from statistics import median
from zipfile import BadZipFile

import cuda_suite as cuda
from compare_cyberpunk import require
from summarize_suite import summarize


METRICS = {"cp": ("avg", "low1"), "wk": ("avg", "low5"),
           "sn": ("avg", "low1", "score"), "sbedx": ("avg", "low1", "score")}
KINDS = {"sn": "SteelNomadDx12", "sbedx": "SolarBayDX12Extreme"}
REPEAT_PCT = 10
TARGET_PCT = 120


def load(path):
    done = path.with_name("DONE")
    doc = json.loads(path.read_bytes(), object_pairs_hook=cuda.unique_keys)
    if path.name == "summary.json" or done.exists() or any(name in doc for name in cuda.UNITS):
        require(done.read_text(encoding="utf-8-sig").strip() == "OK", f"{path}: suite failed")
    if any(name in doc for name in cuda.UNITS):
        require(doc == summarize(path.parent), "summary differs from current capture")
    return doc


def text(obj, key):
    value = obj[key]
    require(isinstance(value, str) and value.strip(), f"invalid {key}")
    return value


def positive(value):
    return type(value) in (float, int) and math.isfinite(value) and value > 0


@lru_cache(maxsize=1)
def contracts():
    ptx, reference = cuda.kernel(), cuda.expected()
    return {name: cuda.contract(name, ptx, reference) for name in cuda.UNITS}


def cuda_rates(name, block, settings, seen):
    require(block["unit"] == cuda.UNITS[name] and block["higher_is_better"] is True,
            f"{name}: wrong unit or direction")
    contract = contracts()[name]
    rates = []
    for i, run in enumerate(block["runs"], 1):
        rate = cuda.rate(run, contract, f"r{i}", settings, seen)
        require(positive(run["rate"]) and run["rate"] == float(rate),
                f"{name} r{i}: inconsistent rate")
        rates.append(rate)
    return rates


def checked_stats(block, name, key, exact=None):
    values = [r[key] for r in block["runs"]]
    require(all(map(positive, values)), f"{name}.{key}: invalid sample")
    center = median(values)
    spread = (max(values) - min(values)) / center * 100
    summary = block[key]
    check_result(summary, f"{name}.{key}")
    require(summary["values"] == values and all(map(positive, summary["values"])) and
            positive(summary["median"]) and summary["median"] == center and
            type(summary["spread_pct"]) in (int, float) and math.isfinite(spread) and
            summary["spread_pct"] == spread, f"{name}.{key}: inconsistent summary")
    if exact is None:
        exact = [Fraction(str(v)) for v in values]
    middle = median(exact)
    return middle, (max(exact) - min(exact)) * 100 / middle


def check_result(obj, name):
    require(isinstance(obj, dict) and obj.get("failed", False) is False
            and obj.get("ok", True) is True and not obj.get("error"), f"{name}: failed result")


def validate(doc, driver, cuda_records):
    check_result(doc, driver)
    meta, events = doc["meta"], doc["events"]
    check_result(meta, "meta")
    check_result(events, "events")
    names, reps = meta.get("workloads"), doc["reps"]
    legacy = not (set(cuda.UNITS) & doc.keys())
    expected = set(METRICS) if legacy else set(METRICS) | set(cuda.UNITS)
    require(isinstance(names, list) and len(names) == len(expected) and set(names) == expected
            and expected <= doc.keys()
            and all(k in expected or not isinstance(v, dict) or v.get("runs", []) == []
                    for k, v in doc.items()), "expected four archived games or all six workloads")
    require(type(reps) is int and type(meta.get("reps")) is int and reps == meta["reps"] >= 3,
            "expected at least three scored runs")
    require(meta.get("warmup", legacy) is True, "missing or skipped warmup")
    require(text(doc, "dir") == meta["label"] and text(events, "finished") and
            events["system_display_events"] == events["app_errors"] == [] and
            type(events["logonui"]) is int and events["logonui"] == 0, "unclean suite")
    require(re.fullmatch(rf"{driver} .+\\{driver}\.sys sha256=[0-9a-fA-F]{{64}}",
                         text(meta, "kmd")), f"expected {driver}")
    for key in ("driver_version", "boot", "started"):
        text(meta, key)
    suffix = " (nvdriver-windows)" if driver == "nvdriver_wddm" else ""
    gpu = text(meta, "gpu").removesuffix(suffix)
    require(gpu in ("NVIDIA GeForce RTX 5090", "NVIDIA GeForce RTX 5070 Ti")
            and meta["gpu"] == gpu + suffix, "unexpected GPU")
    settings = {k: text(meta, k) for k in ("os", "umd", "power_plan")}
    if not legacy:
        require(re.fullmatch(r"[a-z]:\\.+\\nvldumdx\.dll", settings["umd"], re.I),
                "unexpected D3D user-mode driver")
        for key in ("umd_sha256", "cuda_sha256"):
            digest = text(meta, key).lower()
            require(re.fullmatch("[0-9a-f]{64}", digest) and digest != "0" * 64, f"invalid {key}")
            settings[key] = digest
    settings.update(gpu=gpu, workloads=names, reps=reps, warmup=meta.get("warmup"))
    settings["hags"] = meta["hags"]
    require(meta["hags"] is None or type(meta["hags"]) is int, "invalid HAGS setting")
    # Windows renumbers the same virtual display across boots.
    settings["display"] = re.sub(r"DISPLAY\d+ ", "DISPLAY ", text(meta, "display"), count=1)
    for key in ("cp_settings_sha256", "wk_settings_sha256"):
        require(re.fullmatch("[0-9A-Fa-f]{64}", text(meta, key)), f"invalid {key}")
        settings[key] = meta[key].lower()

    stats = {}
    for name in names:
        block = doc[name]
        check_result(block, name)
        runs = block["runs"]
        require(isinstance(runs, list) and len(runs) == reps, f"{name}: incomplete runs")
        for r in runs:
            check_result(r, name)
        if name in cuda.UNITS:
            rates = cuda_rates(name, block, settings, cuda_records)
            stats[f"{name}.rate"] = checked_stats(block, name, "rate", rates)
            continue
        seen = set()
        for i, r in enumerate(runs, 1):
            require(r.get("tag", f"r{i}") == f"r{i}", f"{name}: unexpected run tag")
            if name in ("cp", "wk"):
                require(positive(r["min"]) and positive(r["max"]) and positive(r["avg"])
                        and r["min"] <= r["avg"] <= r["max"], f"{name}: invalid FPS")
            if name != "wk":
                require(type(r["frames"]) is int and r["frames"] > 101, f"{name}: missing frames")
            if name == "cp":
                require(positive(r["vram"]) and r["vram"] == runs[0]["vram"] and
                        r["gpu"] == meta["gpu"] and type(r["fsr2"]) is bool and
                        positive(r["seconds"]) and r["seconds"] >= 60 and
                        math.isclose(r["avg"], r["frames"] / r["seconds"], rel_tol=1e-5),
                        "cp: invalid adapter or timing")
                config = (text(r, "preset"), text(r, "res"), r["fsr2"], text(r, "drv"))
            elif name == "wk":
                require(positive(r["low5"]) and r["min"] <= r["low5"] <= r["max"], "wk: invalid low")
                config = tuple(text(r, k) if k in r else None for k in ("sampling", "fg"))
            else:
                require(type(r["score"]) is int and r["kind"] == KINDS[name],
                        f"{name}: invalid 3DMark result or wrong API")
                config = text(r, "app")
            # Independent Wukong scorecards can agree on all four whole-FPS readings.
            if name != "wk":
                sample = tuple(r[k] for k in (*METRICS[name], "frames"))
                require(sample not in seen, f"{name}: duplicate sample")
                seen.add(sample)
            require(settings.setdefault(name, config) == config, f"{name}: settings changed")
        for key in METRICS[name]:
            stats[f"{name}.{key}"] = checked_stats(block, name, key)
    return settings, stats


def compare(stock, candidate):
    cuda_records = set()
    a, reference = validate(stock, "nvlddmkm", cuda_records)
    b, port = validate(candidate, "nvdriver_wddm", cuda_records)
    require(stock["meta"]["boot"] != candidate["meta"]["boot"], "expected separate boots")
    changed = sorted(key for key in a.keys() | b.keys() if a.get(key) != b.get(key))
    require(not changed, f"unmatched settings: {changed}")
    rows = {}
    for key, (base, base_spread) in reference.items():
        value, spread = port[key]
        # Same repeat rule as compare_cyberpunk.py, applied independently.
        name, metric = key.split(".")
        unit = cuda.UNITS.get(name, "points" if metric == "score" else "FPS")
        pct = value * 100 / base
        rows[key] = dict(direction="higher", unit=unit, stock=float(base), nvdriver=float(value),
                         percent_of_stock=float(pct), meets_parity=value >= base, meets_target=pct >= TARGET_PCT,
                         stock_spread_pct=float(base_spread), nvdriver_spread_pct=float(spread),
                         repeat=max(base_spread, spread) > REPEAT_PCT)
    full = "device" in a
    return dict(scope="six_workloads" if full else "legacy_four_games",
                stock=stock["dir"], nvdriver=candidate["dir"], gpu=a["gpu"], reps=a["reps"],
                parity_pct=100, target_pct=TARGET_PCT,
                repeat_above_spread_pct=REPEAT_PCT, metrics=rows,
                passed=full and all(r["meets_target"] and not r["repeat"] for r in rows.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stock", type=Path)
    parser.add_argument("nvdriver", type=Path)
    args = parser.parse_args()
    try:
        report = compare(load(args.stock), load(args.nvdriver))
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError, TypeError, KeyError, ArithmeticError, BadZipFile, AttributeError) as exc:
        parser.error(f"invalid suite pair: {exc}")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
