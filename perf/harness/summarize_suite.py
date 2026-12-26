#!/usr/bin/env python3
"""Summarize one paired_suite.ps1 result directory into summary.json.

Usage: summarize_suite.py <result-dir>

Cyberpunk: averages from the game reports, 1% low from frames.csv. 3DMark: score and average
from Result.xml, 1% low from the per-frame timestamps. Wukong writes no report file, so its
scorecard values are read from the captured result screens into wk_manual.json
([{"avg": 100, "low5": 89, "max": 123, "min": 63}, ...]) before running this.
"""
import argparse, csv, json, math, re, zipfile
from pathlib import Path
from statistics import median
import cuda_suite as cuda

def read_json(path):
    return json.loads(path.read_bytes(), object_pairs_hook=cuda.unique_keys)

def p1_low(ms):
    s = sorted(ms); return 1000.0 / s[min(len(s) - 1, math.floor(0.99 * len(s)))]

def cp(d, reps):
    runs = []
    for i in range(1, reps + 1):
        j = d / f"cp_r{i}.json"
        if not j.exists(): raise ValueError(f"{d.name}: missing cp_r{i}.json ({reps} scored runs expected)")
        info = read_json(j)["Data"]
        ms = []
        # Same frame contract as compare_cyberpunk; that reader requires a 5090.
        with open(d / f"cp_r{i}-frames.csv", newline="", encoding="utf-8-sig") as f:
            rd = csv.reader(f, skipinitialspace=True)
            if next(rd, [])[:2] != ["Frame index", "Frame time (ms)"]:
                raise ValueError(f"{j}: wrong CSV header")
            for index, row in enumerate(rd):
                if len(row) < 2 or int(row[0]) != index or not 0 < float(row[1]) < math.inf:
                    raise ValueError(f"{j}: invalid frame {index}")
                ms.append(float(row[1]))
        if (len(ms) != info["frameNumber"] or not ms or
                abs(math.fsum(ms) - 1000 * info["time"]) > .005 * len(ms) + 1000 / info["averageFps"]):
            raise ValueError(f"{j}: incomplete frame log")
        runs.append(dict(avg=info["averageFps"], min=info["minFps"], max=info["maxFps"], frames=info["frameNumber"],
                         seconds=info["time"], low1=p1_low(ms), preset=info["presetName"], fsr2=info["FSR2Enabled"],
                         res=f'{info["renderWidth"]}x{info["renderHeight"]}', gpu=info["gpuName"], drv=info["gpuDriverVersion"], vram=info["gpuMemory"]))
    return runs

def tdm(d, test, reps):
    runs = []
    for i in range(1, reps + 1):
        z = d / f"{test}_r{i}.3dmark-result"
        if not z.exists(): raise ValueError(f"{d.name}: missing {z.name} ({reps} scored runs expected)")
        with zipfile.ZipFile(z) as zf:
            xml = zf.read("Result.xml").decode()
            raw = json.loads(zf.read("RawMonitoringData.json"), object_pairs_hook=cuda.unique_keys)
            arielle = zf.read("Arielle.xml").decode(errors="replace")
        score = int(re.search(r"<(\w+?)3DMarkScore>(\d+)<", xml).group(2))
        kind = re.search(r"<(\w+?)3DMarkScore>", xml).group(1)
        fps = float(re.search(r"<\w+GraphicsTest>([\d.]+)<", xml).group(1))
        t = raw.get("BM/FPSTimes:E") or []
        ms = [(b - a) * 1000.0 for a, b in zip(t, t[1:])]
        if any(type(x) not in (int, float) for x in t) or any(not 0 < interval < math.inf for interval in ms):
            raise ValueError(f"{z}: invalid frame timestamps")
        ver = re.search(r"application_version</name><value>([^<]+)", arielle)
        runs.append(dict(score=score, avg=fps, kind=kind, frames=len(t), low1=p1_low(ms) if len(ms) > 100 else None,
                         app=ver.group(1) if ver else None))
    return runs

def stats(runs, key):
    v = [r[key] for r in runs if r.get(key) is not None]
    if not v: return None
    m = median(v); return dict(values=v, median=m, spread_pct=(max(v) - min(v)) / m * 100.0)

def cuda_results(d, meta, events):
    results = {}
    settings, seen = {}, set()
    names = meta["workloads"]
    if isinstance(names, str):
        names = [names]
    if not any(test in names for test in cuda.UNITS):
        return results
    if type(meta["warmup"]) is not bool or type(meta["reps"]) is not int or meta["reps"] < 1:
        raise ValueError(f"{d}: invalid CUDA run counts")
    log = (d / "log.txt").read_bytes().splitlines()
    if (not log or not re.fullmatch(rb"\d\d:\d\d:\d\d SUITE DONE", log[-1])
            or any(re.search(rb"\b(FAIL(?:ED)?|TIMEOUT|CRASH|EXITED|NO RESULT|SUITE DONE)\b", line, re.I)
                   for line in log[:-1]) or any(d.glob("*-fail*"))):
        raise ValueError(f"{d}: unclean suite log")
    if (events["system_display_events"] != [] or events["app_errors"] != []
            or type(events["logonui"]) is not int or events["logonui"] != 0):
        raise ValueError(f"{d}: CUDA suite errors or locked session")
    ptx, reference = cuda.kernel(), cuda.expected()
    for test, unit in cuda.UNITS.items():
        if test not in names:
            continue
        runs = []
        contract = cuda.contract(test, ptx, reference)
        for i in range(0 if meta["warmup"] else 1, meta["reps"] + 1):
            tag = f"r{i}" if i else "warm"
            path = d / f"{test}_{tag}.json"
            if path.with_suffix(".err").stat().st_size:
                raise ValueError(f"{path}: CUDA stderr not empty")
            run = read_json(path)
            rate = cuda.rate(run, contract, tag, settings, seen)
            if i:
                runs.append(dict(contract, tag=tag, ns=run["ns"], rate=float(rate), **settings))
        results[test] = dict(runs=runs, unit=unit, higher_is_better=True, rate=stats(runs, "rate"))
    return results


def summarize(d):
    if (d / "DONE").read_text(encoding="utf-8-sig").strip() != "OK":
        raise ValueError(f"{d.name}: suite did not finish cleanly")
    out = {"dir": d.name}
    for key in ("meta", "events"):
        path = d / f"{key}.json"
        if path.exists():
            out[key] = read_json(path)
    meta = out.get("meta", {})
    # Older captures had three scored runs and no workload list.
    reps = out["reps"] = meta.get("reps", 3)
    extensions = {"cp": ".json", "wk": "-result.png", "sn": ".3dmark-result",
                  "sbe": ".3dmark-result", "sbedx": ".3dmark-result"}
    workloads = meta.get("workloads")
    if workloads is None:
        workloads = [k for k, ext in extensions.items() if any(d.glob(f"{k}_r*{ext}"))]
    if isinstance(workloads, str):
        workloads = [workloads]
    if len(set(workloads)) != len(workloads) or set(workloads) - extensions.keys() - cuda.UNITS.keys():
        raise ValueError("unknown or duplicate workload")
    for path in d.iterdir():
        sample = re.fullmatch(r"(cp|wk|sn|sbe|sbedx|fill|dtoh)_r(\d+)(?:-result\.png|\.json|\.err|\.3dmark-result|-frames\.csv)", path.name)
        if sample and (sample[1] not in workloads or sample[2].startswith("0") or not 1 <= int(sample[2]) <= reps):
            raise ValueError(f"{path}: undeclared scored run")
    results = cuda_results(d, meta, out.get("events", {})) if "workloads" in meta else {}
    out.update(results)
    if results and meta["warmup"]:
        for name in workloads:
            if name in cuda.UNITS:
                continue
            for ext in ([extensions[name], "-frames.csv"] if name == "cp" else [extensions[name]]):
                path = d / f"{name}_warm{ext}"
                if not path.is_file() or not path.stat().st_size:
                    raise ValueError(f"{path}: missing warm-up")
    for name in ("cp", "sn", "sbe", "sbedx"):
        runs = []
        if name in workloads:
            runs = cp(d, reps) if name == "cp" else tdm(d, name, reps)
        out[name] = dict(runs=runs, avg=stats(runs, "avg"), low1=stats(runs, "low1"), score=stats(runs, "score"))
    if "wk" in workloads:
        if results:
            for i in range(1, reps + 1):
                image = d / f"wk_r{i}-result.png"
                if not image.is_file() or not image.stat().st_size:
                    raise ValueError(f"{image}: missing Wukong result")
        wk = d / "wk_manual.json"
        if not wk.exists():
            raise ValueError(f"{d.name}: read the {reps} Wukong result screens into wk_manual.json first")
        runs = read_json(wk)
        if len(runs) != reps:
            raise ValueError(f"{d.name}: wk_manual.json has {len(runs)} runs, {reps} expected")
        out["wk"] = dict(runs=runs, avg=stats(runs, "avg"), low5=stats(runs, "low5"))
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    d = parser.parse_args().directory
    out = summarize(d)
    summary = d / "summary.json"
    payload = json.dumps(out, indent=1, allow_nan=False)
    try:
        with summary.open("x", encoding="utf-8") as f:
            f.write(payload)
    except FileExistsError:
        if summary.is_symlink() or not summary.is_file() or summary.read_text(encoding="utf-8") != payload:
            parser.error("summary.json exists and differs; preserve it and use a fresh capture directory")
    for test in cuda.UNITS.keys() & out.keys():
        rate = out[test]["rate"]
        print(f"{d.name} {test} {rate['median']:.4f} {out[test]['unit']} spread {rate['spread_pct']:.2f}%")
    for k in ("cp", "wk", "sn", "sbe", "sbedx"):
        if k in out and out[k]["runs"]:
            a = out[k]["avg"]; l = out[k].get("low1") or out[k].get("low5"); s = out[k].get("score")
            print(f"{d.name:10s} {k:4s} avg {a['median']:8.2f} [{', '.join(f'{x:.2f}' for x in a['values'])}] spread {a['spread_pct']:.2f}%"
                  + (f" | low {l['median']:.2f}" if l else "") + (f" | score {s['median']:.0f} {out[k]['runs'][0]['kind']}" if s else ""))
