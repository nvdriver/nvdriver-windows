"""Check 15-second PresentMon 2.6.1 windows on the 60 Hz MTT desktop.

Reports application presents. A timing ratio requires separate verification of
driver identity, API, content, settings and effective frame limits. The CSV
alone cannot verify those or tell which frames reached the display.
"""
import argparse
import csv
from decimal import Decimal, InvalidOperation
import hashlib
import io
import json
import math
from pathlib import Path
from statistics import median


APPS = {"goose": "Untitled.exe", "togges": "Togges-Win64-Shipping.exe",
        "wobbly": "Wobbly Life.exe"}
FIELDS = {"Application", "ProcessID", "SwapChainAddress", "PresentRuntime",
          "SyncInterval", "PresentFlags", "TimeInMs", "MsBetweenPresents"}


def read_window(path, game):
    data = Path(path).read_bytes()
    rows = csv.DictReader(io.StringIO(data.decode("utf-8-sig")), strict=True)
    names = rows.fieldnames or []
    if not FIELDS.issubset(names) or len(names) != len(set(names)):
        raise ValueError(f"{path} unexpected columns")
    stream = None
    last = None
    times = []
    # Normalize timing identity across line endings, column order and exports
    # with different output precision. Include the relative timestamp.
    key = hashlib.sha256()
    for row in rows:
        try:
            current = (int(row["ProcessID"]), int(row["SwapChainAddress"], 16),
                       int(row["SyncInterval"]), int(row["PresentFlags"]))
            stamp = Decimal(row["TimeInMs"])
            interval = Decimal(row["MsBetweenPresents"])
        except (InvalidOperation, TypeError, ValueError) as exc:
            raise ValueError(f"{path} bad row {rows.line_num}") from exc
        pid, chain, sync, flags = current
        if (None in row or None in row.values() or row["Application"] != APPS[game]
                or row["PresentRuntime"] != "DXGI" or min(pid, chain) <= 0
                or not 0 <= sync <= 4 or flags < 0 or (stream and stream != current)):
            raise ValueError(f"{path} unexpected or mixed stream at {rows.line_num}")
        if (not stamp.is_finite() or not interval.is_finite() or not 0 <= stamp <= 15500
                or not 0 < interval <= 15500 or (last is not None and
                (stamp <= last or abs(stamp - last - interval) > Decimal("0.0002")))):
            raise ValueError(f"{path} inconsistent present timing at {rows.line_num}")
        stream, last = current, stamp
        key.update(f"{stamp:.4f},{interval:.4f}\n".encode("ascii"))
        times.append(float(interval))
    duration = math.fsum(times)
    if (len(times) < 2 or not 14500 <= duration <= 15500 or last < 14500):
        raise ValueError(f"{path} expected a full 15-second trace")
    times.sort()
    count = len(times)
    slow = times[-math.ceil(count / 100):]
    return dict(frames=count, seconds=duration / 1000, avg_fps=count * 1000 / duration,
                median_fps=1000 / median(times), low_fps=1000 / times[99 * count // 100],
                slowest_percent_fps=1000 * len(slow) / math.fsum(slow), max_ms=times[-1],
                sync_interval=sync, present_flags=flags, pid=pid, swap_chain=hex(chain),
                timing_sha256=key.hexdigest(), csv_sha256=hashlib.sha256(data).hexdigest())


def unique(runs):
    if len({r["timing_sha256"] for r in runs}) != len(runs):
        raise ValueError("duplicate recording")


def summarize(game, paths):
    if len(paths) != 3:
        raise ValueError("expected three windows")
    runs = [read_window(path, game) for path in paths]
    unique(runs)
    if len({(r["sync_interval"], r["present_flags"]) for r in runs}) != 1:
        raise ValueError("presentation mode changed between windows")
    averages = [r["avg_fps"] for r in runs]
    center = median(averages)
    spread = 100 * (max(averages) - min(averages)) / center
    warnings = []
    if runs[0]["sync_interval"]:
        warnings.append("Nonzero requested sync interval. Check effective VSync separately.")
    # A review flag only. Interval zero alone cannot establish uncapped output.
    if any(abs(center - 60 / n) <= 0.02 * (60 / n) for n in (1, 2, 3, 4)):
        warnings.append("Within 2% of the MTT refresh rate or a divisor. Check pacing.")
    if spread > 10:
        warnings.append("Repeat spread exceeds 10%. Rerun this triplet.")
    return dict(game=game, runs=runs, min_avg_fps=min(averages), max_avg_fps=max(averages),
                median_avg_fps=center, median_fps=median(r["median_fps"] for r in runs),
                median_low_fps=median(r["low_fps"] for r in runs),
                spread_percent=spread, repeat_needed=spread > 10, warnings=warnings)


def compare(game, stock, candidate):
    a, b = summarize(game, stock), summarize(game, candidate)
    unique(a["runs"] + b["runs"])
    if a["runs"][0]["present_flags"] != b["runs"][0]["present_flags"]:
        raise ValueError("different PresentFlags across drivers")
    return {"stock": a, "candidate": b,
            "relative_fps": None if a["warnings"] or b["warnings"]
            else b["median_avg_fps"] / a["median_avg_fps"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game", choices=APPS)
    parser.add_argument("--stock", nargs=3, type=Path, required=True)
    parser.add_argument("--candidate", nargs=3, type=Path)
    args = parser.parse_args()
    try:
        if args.candidate:
            report = compare(args.game, args.stock, args.candidate)
            blocked = report["relative_fps"] is None
        else:
            report = summarize(args.game, args.stock)
            blocked = bool(report["warnings"])
    except (OSError, csv.Error, ValueError) as exc:
        parser.error(str(exc))
    print(json.dumps(report, indent=2, allow_nan=False))
    return int(blocked)


if __name__ == "__main__":
    raise SystemExit(main())
