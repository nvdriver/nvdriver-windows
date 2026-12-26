#!/usr/bin/env python3
"""tracehist.py LOG [N]: per-register read/write counts of a vfio_region trace of BAR0.
Access counts are exact. The three values shown per register are the most frequent among the first 256
distinct values seen for it; a register with more distinct values says how many accesses fell outside."""
import re, sys, collections
rd = collections.Counter(); wr = collections.Counter(); vals = collections.defaultdict(collections.Counter)
CAP = 256   # distinct values tracked per register; accesses with further values are counted as 'other'
other = collections.Counter()
pr = re.compile(r'vfio_region_read\s.*region0\+(0x[0-9a-f]+), \d+\) = (0x[0-9a-f]+)')
pw = re.compile(r'vfio_region_write\s.*region0\+(0x[0-9a-f]+), (0x[0-9a-f]+), \d+')
t0 = t1 = None
for l in open(sys.argv[1]):
    ts = l.split(' ', 1)[0]
    if t0 is None: t0 = ts
    t1 = ts
    m = pr.search(l)
    if m: o = int(m.group(1), 16); rd[o] += 1; k = ('r', o)
    else:
        m = pw.search(l)
        if not m: continue
        o = int(m.group(1), 16); wr[o] += 1; k = ('w', o)
    v = vals[k]
    if m.group(2) in v or len(v) < CAP: v[m.group(2)] += 1   # known values keep counting past the cap
    else: other[k] += 1
n = int(sys.argv[2]) if len(sys.argv) > 2 else 20
print(f"{sys.argv[1]}: {t0} .. {t1}  reads {sum(rd.values())} ({len(rd)} regs)  writes {sum(wr.values())} ({len(wr)} regs)")
print("reads:")
def top(k): return str(dict(vals[k].most_common(3))) + (" +%d with values beyond the first %d" % (other[k], CAP) if other[k] else "")
for o, c in rd.most_common(n): print("  0x%06x %8d  %s" % (o, c, top(('r', o))))
print("writes:")
for o, c in wr.most_common(n): print("  0x%06x %8d  %s" % (o, c, top(('w', o))))
