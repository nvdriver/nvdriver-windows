#!/usr/bin/env python3
"""tracehist.py LOG [N]: per-register read/write counts of a vfio_region trace of BAR0."""
import re, sys, collections
rd = collections.Counter(); wr = collections.Counter(); vals = collections.defaultdict(collections.Counter)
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
    if len(vals[k]) < 40: vals[k][m.group(2)] += 1
n = int(sys.argv[2]) if len(sys.argv) > 2 else 20
print(f"{sys.argv[1]}: {t0} .. {t1}  reads {sum(rd.values())} ({len(rd)} regs)  writes {sum(wr.values())} ({len(wr)} regs)")
print("reads:")
for o, c in rd.most_common(n): print("  0x%06x %8d  %s" % (o, c, dict(vals[('r', o)].most_common(3))))
print("writes:")
for o, c in wr.most_common(n): print("  0x%06x %8d  %s" % (o, c, dict(vals[('w', o)].most_common(3))))
