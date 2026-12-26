#!/usr/bin/env python3
"""Render a capsweep result JSON as Markdown:  python report.py result.json result.md [--claims claims.json]

Everything in the report is read from the JSON (i.e. was measured by the sweep run that produced it). The claims
section resolves each claim's JSON keys to the measured value; claims with no key are "not covered by the sweep".
"""
import argparse, json, os, sys


def esc(s):
    return str(s).replace("|", "\\|").replace("\n", " ").replace("\r", "")


def scalars(ev, limit=230):
    parts = []
    for k, v in ev.items():
        if isinstance(v, (dict, list)) or v is None:
            continue
        s = "%s=%s" % (k, v)
        if len(s) > 90:
            continue
        parts.append(s)
    out = "; ".join(parts)
    return out if len(out) <= limit else out[:limit - 3] + "..."


def lookup(caps, cid, path):
    c = caps.get(cid)
    if c is None:
        return None, "(capability id %s not in this JSON)" % cid
    v = c["evidence"] if path else c["status"]
    for p in path:
        if isinstance(v, dict) and p in v:
            v = v[p]
        elif isinstance(v, list) and isinstance(p, int) and p < len(v):
            v = v[p]
        else:
            return c, "(no evidence key %s; status %s: %s)" % ("/".join(str(x) for x in path), c["status"], c["detail"])
    if isinstance(v, (dict, list)):
        v = json.dumps(v)
        if len(v) > 160:
            v = v[:157] + "..."
    return c, v


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("json")
    ap.add_argument("md")
    ap.add_argument("--claims", default="")
    a = ap.parse_args()
    with open(a.json, "r", encoding="utf-8") as f:
        data = json.load(f)
    h, caps = data["header"], data["capabilities"]
    by_id = {c["id"]: c for c in caps}
    L = []
    L.append("# Capability sweep: driver %s%s" % (h.get("driver_version"), (" (%s)" % h["driver_version_nvidia_style"]) if h.get("driver_version_nvidia_style") else ""))
    L.append("")
    L.append("- GPU (Win32_VideoController): **%s**, driver version **%s**" % (h.get("gpu_name"), h.get("driver_version")))
    L.append("- Run date (UTC): %s; OS build %s; Python %s" % (h.get("date_utc"), h.get("os_build"), h.get("python")))
    L.append("- Source of every value below: `%s` (`capabilities[].evidence`). Nothing here is from documentation or memory." % os.path.basename(a.json))
    L.append("- Status meaning: PASS = the call/workload succeeded and its self-check held; FAIL = error code or wrong result "
             "(code in evidence); NOT TESTABLE HERE = this machine cannot exercise it (reason given).")
    L.append("")
    L.append("## Summary")
    L.append("")
    L.append("| Group | PASS | FAIL | NOT TESTABLE HERE | seconds |")
    L.append("|---|---:|---:|---:|---:|")
    tot = [0, 0, 0]
    for g, s in h.get("summary", {}).items():
        L.append("| %s | %d | %d | %d | %s |" % (g, s["PASS"], s["FAIL"], s["NOT TESTABLE HERE"], h.get("group_seconds", {}).get(g, "")))
        tot = [tot[0] + s["PASS"], tot[1] + s["FAIL"], tot[2] + s["NOT TESTABLE HERE"]]
    L.append("| **total** | **%d** | **%d** | **%d** | |" % tuple(tot))
    L.append("")
    groups = []
    for c in caps:
        if c["group"] not in groups:
            groups.append(c["group"])
    for g in groups:
        L.append("## Group: %s" % g)
        L.append("")
        L.append("| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |")
        L.append("|---|---|---|---|")
        for c in caps:
            if c["group"] != g:
                continue
            L.append("| `%s` | %s | %s | %s |" % (c["id"], c["status"], esc(scalars(c["evidence"])), esc(c["detail"])))
        L.append("")
    if a.claims and os.path.exists(a.claims):
        with open(a.claims, "r", encoding="utf-8") as f:
            cl = json.load(f)
        L.append("## README / PARITY_AND_UNLOCKS claims vs what this driver shows")
        L.append("")
        L.append(cl.get("preamble", ""))
        L.append("")
        L.append("Driver measured in this file: **%s**. The column \"measured here\" is only about that driver." % h.get("driver_version"))
        L.append("")
        L.append("| # | Claim (source) | Coverage | Measured here (JSON key = value) | Note |")
        L.append("|---:|---|---|---|---|")
        for n, c in enumerate(cl["claims"], 1):
            cells = []
            for k in c.get("keys", []):
                cap, v = lookup(by_id, k["id"], k.get("path", []))
                keyname = "`%s`%s" % (k["id"], (" / `%s`" % "/".join(str(x) for x in k["path"])) if k.get("path") else " status")
                cells.append("%s = **%s**" % (keyname, esc(v)))
            cov = c.get("coverage", "MEASURED" if c.get("keys") else "not covered by the sweep")
            L.append("| %d | %s (%s) | %s | %s | %s |" % (n, esc(c["claim"]), esc(c["source"]), cov,
                                                        "<br>".join(cells) if cells else "-", esc(c.get("note", ""))))
        L.append("")
    with open(a.md, "w", encoding="utf-8") as f:
        f.write("\n".join(L) + "\n")
    print("wrote", a.md)


if __name__ == "__main__":
    sys.exit(main())
