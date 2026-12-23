#!/usr/bin/env python3
"""Summarize one paired_suite.ps1 result directory into summary.json.

Usage: summarize_suite.py <result-dir>

Cyberpunk: averages from the game reports, 1% low from frames.csv. 3DMark: score and average
from Result.xml, 1% low from the per-frame timestamps. Wukong writes no report file, so its
scorecard values are read from the captured result screens into wk_manual.json
([{"avg": 100, "low5": 89, "max": 123, "min": 63}, ...]) before running this.
"""
import csv, json, math, re, sys, zipfile, io
from pathlib import Path
from statistics import median

def p1_low(ms):
    s = sorted(ms); return 1000.0 / s[min(len(s) - 1, math.floor(0.99 * len(s)))]

def cp(d, reps):
    runs = []
    for i in range(1, reps + 1):
        j = d / f"cp_r{i}.json"
        if not j.exists(): raise SystemExit(f"{d.name}: missing cp_r{i}.json ({reps} scored runs expected)")
        info = json.loads(j.read_bytes())["Data"]
        ms = []
        with open(d / f"cp_r{i}-frames.csv", newline="") as f:
            rd = csv.reader(f); hdr = next(rd)
            for row in rd:
                try: ms.append(float(row[1]))
                except (ValueError, IndexError): pass
        runs.append(dict(avg=info["averageFps"], min=info["minFps"], max=info["maxFps"], frames=info["frameNumber"],
                         seconds=info["time"], low1=p1_low(ms), preset=info["presetName"], fsr2=info["FSR2Enabled"],
                         res=f'{info["renderWidth"]}x{info["renderHeight"]}', gpu=info["gpuName"], drv=info["gpuDriverVersion"], vram=info["gpuMemory"]))
    return runs

def tdm(d, test, reps):
    runs = []
    for i in range(1, reps + 1):
        z = d / f"{test}_r{i}.3dmark-result"
        if not z.exists(): raise SystemExit(f"{d.name}: missing {z.name} ({reps} scored runs expected)")
        with zipfile.ZipFile(z) as zf:
            xml = zf.read("Result.xml").decode()
            raw = json.loads(zf.read("RawMonitoringData.json"))
            arielle = zf.read("Arielle.xml").decode(errors="replace")
        score = int(re.search(r"<(\w+?)3DMarkScore>(\d+)<", xml).group(2))
        kind = re.search(r"<(\w+?)3DMarkScore>", xml).group(1)
        fps = float(re.search(r"<\w+GraphicsTest>([\d.]+)<", xml).group(1))
        t = raw.get("BM/FPSTimes:E") or []
        ms = [(b - a) * 1000.0 for a, b in zip(t, t[1:]) if b > a]
        ver = re.search(r"application_version</name><value>([^<]+)", arielle)
        runs.append(dict(score=score, avg=fps, kind=kind, frames=len(t), low1=p1_low(ms) if len(ms) > 100 else None,
                         app=ver.group(1) if ver else None))
    return runs

def stats(runs, key):
    v = [r[key] for r in runs if r.get(key) is not None]
    if not v: return None
    m = median(v); return dict(values=v, median=m, spread_pct=(max(v) - min(v)) / m * 100.0)

d = Path(sys.argv[1]); out = {"dir": d.name}
meta = json.loads((d / "meta.json").read_text(encoding="utf-8-sig")) if (d / "meta.json").exists() else {}
# Suites recorded before `reps` and `workloads` were written to meta.json ran three scored runs;
# their workloads are inferred from the files present.
reps = int(meta.get("reps", 3)); out["reps"] = reps
present = lambda k, ext: any(d.glob(f"{k}_r*{ext}"))
workloads = meta.get("workloads") or [k for k, ext in (("cp", ".json"), ("wk", "-result.png"), ("sn", ".3dmark-result"), ("sbe", ".3dmark-result"), ("sbedx", ".3dmark-result")) if present(k, ext)]
if isinstance(workloads, str): workloads = [workloads]
done = (d / "DONE").read_text(encoding="utf-8-sig").strip() if (d / "DONE").exists() else "missing"
if not done.startswith("OK"): raise SystemExit(f"{d.name}: suite did not finish cleanly (DONE: {done})")
for name in ("cp", "sn", "sbe", "sbedx"):
    if name not in workloads: out[name] = dict(runs=[], avg=None, low1=None, score=None); continue
    runs = cp(d, reps) if name == "cp" else tdm(d, name, reps)
    out[name] = dict(runs=runs, avg=stats(runs, "avg"), low1=stats(runs, "low1"), score=stats(runs, "score"))
if "wk" in workloads:
    wk = d / "wk_manual.json"
    if not wk.exists(): raise SystemExit(f"{d.name}: wk_manual.json missing (read the {reps} Wukong result screens into it first)")
    runs = json.loads(wk.read_text())
    if len(runs) != reps: raise SystemExit(f"{d.name}: wk_manual.json has {len(runs)} runs, {reps} expected")
    out["wk"] = dict(runs=runs, avg=stats(runs, "avg"), low5=stats(runs, "low5"))
for f in ("meta.json", "events.json"):
    if (d / f).exists(): out[f[:-5]] = json.loads((d / f).read_text(encoding="utf-8-sig"))
(d / "summary.json").write_text(json.dumps(out, indent=1))
for k in ("cp", "wk", "sn", "sbe", "sbedx"):
    if k in out and out[k]["runs"]:
        a = out[k]["avg"]; l = out[k].get("low1") or out[k].get("low5"); s = out[k].get("score")
        print(f"{d.name:10s} {k:4s} avg {a['median']:8.2f} [{', '.join(f'{x:.2f}' for x in a['values'])}] spread {a['spread_pct']:.2f}%"
              + (f" | low {l['median']:.2f}" if l else "") + (f" | score {s['median']:.0f} {out[k]['runs'][0]['kind']}" if s else ""))
