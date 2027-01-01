#!/usr/bin/env python3
"""Print list-price USD for one result dir (sum over rows.jsonl). Prices as in bench/bfcl/run.py."""
import json, sys, glob, os
d = sys.argv[1]
P = {"mini": (0.75, 4.50, 0.075), "41": (2.00, 8.00, 0.50)}  # uncached in, out, cached in
tot = 0.0; n = 0
for f in glob.glob(os.path.join(d, "rows.jsonl")):
    for line in open(f):
        r = json.loads(line); t = r.get("tokens") or {}
        i, o, c = P["mini" if "mini" in r.get("model", d) else "41"]
        inp = t.get("input", 0) or 0; cached = t.get("cached", 0) or 0; out = t.get("output", 0) or 0
        if r.get("usd") is not None:
            tot += r["usd"]
        else:
            tot += ((inp - cached) * i + cached * c + out * o) / 1e6
        n += 1
print(f"{tot:.4f} {n}")
