#!/usr/bin/env python3
"""Judge a soak run (perf/harness/soak.ps1) by the drift rules of harden-plan.md, stage 2.

Usage: soak_judge.py <soak-dir> [--suite-root DIR]      exit code 0 = PASS, 1 = FAIL, 2 = cannot judge

PASS means every rule was applied to real figures and none was broken. A figure that is missing
(no temperature log, a workload without result files, an idle point that could not be read, no
reference in hour 2) makes the verdict CANNOT JUDGE, never PASS.

<soak-dir> holds soak_runs.csv, soak_idle.csv, soak_temp.csv, soak_events.json, SOAK-DONE. The
iterations' suite directories (<name>-NNN) are looked for beside it, or under --suite-root.

Rules, as written in the plan:
- The first hour is settling time and is not scored. Hour 2 is the reference.
- Only matched windows are compared: the same workload, and idle points for memory and handles.
- FAIL if against the reference: a workload's median frame time is more than 3% higher or its 1% low
  more than 5% lower in any two consecutive hours; VRAM in use at an idle point is more than 64 MiB
  higher; kernel pool use at an idle point is more than 1 MiB higher and still rising over the last
  three hours; handle counts at an idle point are more than 100 higher and still rising over the last
  three hours; steady-state temperature under the same workload is more than 3 C higher.
- Any driver, display or application error in the event log is a failure regardless of the numbers.

What this script can and cannot see: frame figures come from each iteration's result files (3DMark
result archives, Cyberpunk's report and frame CSV). Wukong writes no result file, so its frame time is
not judged here (its temperature is). "Kernel pool use" is the system's nonpaged pool, which contains
the driver's allocations; a per-driver figure needs a pool-tag tool and is not collected.
"""
import argparse, csv, json, math, re, sys, zipfile
from datetime import datetime, timedelta
from pathlib import Path
from statistics import median

FRAME_PCT, LOW_PCT, VRAM_MIB, POOL_BYTES, HANDLES, TEMP_C = 3.0, 5.0, 64.0, 1 << 20, 100, 3.0

def p1_low(ms):
    s = sorted(ms); return 1000.0 / s[min(len(s) - 1, math.floor(0.99 * len(s)))]

def tdm(path):
    """(median frame time ms, 1% low fps) from a 3DMark result archive, or None."""
    try:
        with zipfile.ZipFile(path) as zf:
            raw = json.loads(zf.read("RawMonitoringData.json"))
    except (OSError, KeyError, ValueError, zipfile.BadZipFile):
        return None
    t = raw.get("BM/FPSTimes:E") or []
    ms = [(b - a) * 1000.0 for a, b in zip(t, t[1:]) if b > a]
    return (median(ms), p1_low(ms)) if len(ms) > 100 else None

def cp(path):
    try:
        with open(path, newline="") as f:
            rd = csv.reader(f); next(rd)
            ms = [float(r[1]) for r in rd if len(r) > 1 and re.fullmatch(r"[\d.]+", r[1])]
    except (OSError, StopIteration):
        return None
    return (median(ms), p1_low(ms)) if len(ms) > 100 else None

def frame_figures(d, w):
    if w == "cp": return cp(d / "cp_r1-frames.csv")
    if w in ("sn", "sbe", "sbedx"): return tdm(d / f"{w}_r1.3dmark-result")
    return None

def ts(s): return datetime.fromisoformat(s.strip())

def workload_windows(d, start):
    """{workload: (begin, end)} from an iteration's log.txt (times of day; the iteration start gives the date)."""
    marks = []
    try: lines = (d / "log.txt").read_text(encoding="utf-8-sig", errors="replace").splitlines()
    except OSError: return {}
    for l in lines:
        m = re.match(r"(\d\d):(\d\d):(\d\d) (.*)", l)
        if not m: continue
        t = start.replace(hour=int(m.group(1)), minute=int(m.group(2)), second=int(m.group(3)), microsecond=0)
        if t < start - timedelta(minutes=5): t += timedelta(days=1)          # passed midnight
        s = re.match(r"(\w+) r1 slots", m.group(4))
        marks.append((t, s.group(1) if s else ("END" if m.group(4).startswith("SUITE") else None)))
    out = {}; starts = [(t, w) for t, w in marks if w]
    for (t, w), (t2, _) in zip(starts, starts[1:]):
        if w != "END": out[w] = (t, t2)
    return out

def hour_of(t, t0): return int((t - t0).total_seconds() // 3600) + 1          # hour 1 = first hour

def rising(by_hour, last):
    """True if the hourly medians of the last three hours go up each hour."""
    hs = [h for h in (last - 2, last - 1, last) if h in by_hour]
    return len(hs) == 3 and by_hour[hs[0]] < by_hour[hs[1]] < by_hour[hs[2]]

NO_FRAME_FILE = {"wk"}        # Wukong writes no result file: its frame time cannot be judged from files

def judge(d, suite_root=None):
    d = Path(d); root = Path(suite_root) if suite_root else d.parent
    fails, notes, missing = [], [], []
    def verdict(): return "FAIL" if fails else ("CANNOT JUDGE" if missing else "PASS")
    done = (d / "SOAK-DONE").read_text(encoding="utf-8-sig").strip() if (d / "SOAK-DONE").exists() else "(no SOAK-DONE: still running or interrupted)"
    if done != "COMPLETE": fails.append(f"soak did not complete: {done}")
    runs = list(csv.DictReader((d / "soak_runs.csv").read_text(encoding="utf-8-sig").splitlines()))
    if not runs: return dict(verdict="CANNOT JUDGE", fails=fails, missing=["no iterations recorded"], notes=notes, hours=0)
    t0 = ts(runs[0]["start"]); t_end = ts(runs[-1]["end"]); last_hour = hour_of(t_end - timedelta(seconds=1), t0)
    elapsed = (t_end - t0).total_seconds() / 3600
    try: wanted = list(json.loads((d / "soak_meta.json").read_text(encoding="utf-8-sig"))["workloads"])
    except (OSError, ValueError, KeyError): wanted = None; missing.append("soak_meta.json missing or unreadable: the list of workloads that must have figures is unknown")
    for r in runs:
        if r["result"] != "OK": fails.append(f"iteration {r['iteration']} ({r['label']}): {r['result']}")
    # events
    try: ev = json.loads((d / "soak_events.json").read_text(encoding="utf-8-sig"))
    except (OSError, ValueError): ev = None
    if ev is None or not all(isinstance(ev.get(k), list) for k in ("system", "application", "query_errors")):
        fails.append("soak_events.json missing, unreadable or incomplete: the event log was not checked")
    else:
        for e in ev["query_errors"]: fails.append(f"event log could not be read, so it was not checked: {e}")
        for k in ("system", "application"):
            for e in ev[k]: fails.append(f"event log ({k}): {e}")
    for r in runs:                                   # the suite's own per-iteration event check
        try: se = json.loads((root / r["label"] / "events.json").read_text(encoding="utf-8-sig"))
        except (OSError, ValueError): continue
        for k in ("system_display_events", "app_errors"):        # the file also holds scalars (logonui, finished)
            v = se.get(k)
            for e in (v if isinstance(v, list) else [v] if v else []): fails.append(f"{r['label']} {k}: {e}")
    if elapsed < 3:
        missing.append(f"only {elapsed:.2f} hours recorded: hour 1 is settling time and hour 2 the reference, so at least three hours are needed to apply a drift rule")
        return dict(verdict=verdict(), fails=fails, missing=missing, notes=notes, hours=round(elapsed, 2))
    # temperature samples
    temps = []
    try:
        for r in csv.DictReader((d / "soak_temp.csv").read_text(encoding="utf-8-sig").splitlines()):
            try: temps.append((ts(r["time"]), float(r["temp_c"])))
            except (ValueError, KeyError): pass
    except OSError: pass
    if not temps: missing.append("soak_temp.csv missing or empty: the temperature rule cannot be applied")
    # per-workload figures by hour (an iteration belongs to the hour its workload window ends in)
    frame, low, heat, ran = {}, {}, {}, {}        # ran[w]: the hours in which a run of w ended
    for r in runs:
        if r["result"] != "OK": continue
        it_dir = root / r["label"]; start = ts(r["start"])
        for w, (b, e) in workload_windows(it_dir, start).items():
            h = hour_of(e, t0); ran.setdefault(w, set()).add(h)
            f = frame_figures(it_dir, w)
            if f:
                frame.setdefault(w, {}).setdefault(h, []).append(f[0]); low.setdefault(w, {}).setdefault(h, []).append(f[1])
            mid = b + (e - b) / 2                     # steady state: the second half of the workload
            tt = [v for t, v in temps if mid <= t <= e]
            if tt: heat.setdefault(w, {}).setdefault(h, []).append(median(tt))
    def hourly(m): return {w: {h: median(v) for h, v in hs.items()} for w, hs in m.items()}
    frame, low, heat = hourly(frame), hourly(low), hourly(heat)
    for w in (wanted if wanted is not None else sorted(ran)):
        # Hours are judged per workload, on the hours in which that workload actually ran: the last iteration
        # may run past the deadline, so the final partial hour need not contain every workload.
        later = sorted(h for h in ran.get(w, ()) if h >= 3)
        if w not in ran: missing.append(f"{w}: no run found in any iteration's log"); continue
        if w in NO_FRAME_FILE: notes.append(f"{w}: no result file, frame time not judged (temperature is)")
        elif 2 not in frame.get(w, {}): missing.append(f"{w}: no frame figures from hour 2, so there is no reference")
        elif not any(h in frame[w] for h in later): missing.append(f"{w}: no frame figures after hour 2")
        else:
            ref_f, ref_l = frame[w][2], low[w][2]; bad_prev = False; prev_h = 0
            for h in later:
                if h not in frame[w]: missing.append(f"{w}: ran in hour {h} but left no frame figures"); bad_prev = False; continue
                df = (frame[w][h] / ref_f - 1) * 100; dl = (1 - low[w][h] / ref_l) * 100
                bad = df > FRAME_PCT or dl > LOW_PCT
                if bad and bad_prev and h == prev_h + 1:          # consecutive hours only; a gap resets the count
                    fails.append(f"{w}: hours {prev_h} and {h}: median frame time {df:+.1f}% and 1% low {-dl:+.1f}% against hour 2 (limits +{FRAME_PCT:.0f}% / -{LOW_PCT:.0f}%)")
                bad_prev = bad; prev_h = h
        if not temps: continue
        if 2 not in heat.get(w, {}): missing.append(f"{w}: no temperature samples from hour 2, so there is no reference")
        elif not any(h in heat[w] for h in later): missing.append(f"{w}: no temperature samples after hour 2")
        else:
            for h in later:
                if h not in heat[w]: missing.append(f"{w}: ran in hour {h} but there are no temperature samples for its steady state")
                elif heat[w][h] - heat[w][2] > TEMP_C:
                    fails.append(f"{w}: hour {h}: steady-state temperature {heat[w][h]:.1f} C against {heat[w][2]:.1f} C in hour 2 (limit +{TEMP_C:.0f} C)")
    # idle points
    idle = []
    for r in csv.DictReader((d / "soak_idle.csv").read_text(encoding="utf-8-sig").splitlines()):
        try: idle.append((hour_of(ts(r["time"]), t0), float(r["vram_used_mib"]), float(r["pool_nonpaged_bytes"]), float(r["handles_total"])))
        except (ValueError, KeyError, TypeError): missing.append(f"idle point at {r.get('time')} has an unreadable figure")
    ref = [i for i in idle if i[0] == 2]
    if not ref: missing.append("no readable idle point in hour 2: memory and handle rules cannot be applied")
    elif not any(i[0] > 2 for i in idle): missing.append("no readable idle point after hour 2")
    else:
        rv, rp, rh = (median(x[k] for x in ref) for k in (1, 2, 3))
        pool_h, hand_h = {}, {}
        for h, v, p, n in idle:
            pool_h.setdefault(h, []).append(p); hand_h.setdefault(h, []).append(n)
            if h > 2 and v - rv > VRAM_MIB: fails.append(f"hour {h}: VRAM at idle {v:.0f} MiB against {rv:.0f} MiB in hour 2 (limit +{VRAM_MIB:.0f})")
        pool_h = {h: median(v) for h, v in pool_h.items()}; hand_h = {h: median(v) for h, v in hand_h.items()}
        lh = max(pool_h)
        if lh > 2 and pool_h[lh] - rp > POOL_BYTES and rising(pool_h, lh):
            fails.append(f"nonpaged pool at idle {pool_h[lh] / 2**20:.1f} MiB against {rp / 2**20:.1f} MiB in hour 2 and rising over the last three hours")
        if lh > 2 and hand_h[lh] - rh > HANDLES and rising(hand_h, lh):
            fails.append(f"handles at idle {hand_h[lh]:.0f} against {rh:.0f} in hour 2 and rising over the last three hours")
    return dict(verdict=verdict(), fails=fails, missing=missing, notes=notes, hours=round(elapsed, 2),
                frame_ms=frame, low_fps=low, temp_c=heat)

if __name__ == "__main__":
    ap = argparse.ArgumentParser(description="Judge a soak run by the drift rules of harden-plan.md, stage 2.")
    ap.add_argument("soak_dir"); ap.add_argument("--suite-root", help="directory holding the iterations' suite results (default: beside the soak directory)")
    args = ap.parse_args()
    res = judge(args.soak_dir, args.suite_root)
    print(f"{res['verdict']} ({res['hours']} hours)")
    for f in res["fails"]: print("  FAIL:", f)
    for m in res["missing"]: print("  missing:", m)
    for n in res["notes"]: print("  note:", n)
    Path(args.soak_dir, "soak_verdict.json").write_text(json.dumps(res, indent=1))
    sys.exit({"PASS": 0, "FAIL": 1}.get(res["verdict"], 2))
