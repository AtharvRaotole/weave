"""Preregistered confirmation analysis. Reads outcomes only after all four runs finish."""
import json, glob, math, random
from pathlib import Path
from collections import defaultdict

ROOT = Path("/workspace/research/confirm_runs")
assert (ROOT / "DONE").exists(), "confirmation not finished"

def load(tag):
    ds = sorted(glob.glob(str(ROOT / f"*{tag}")))
    assert len(ds) == 1, (tag, ds)
    d = Path(ds[0])
    meta = json.loads((d / "run.json").read_text())
    rows = [json.loads(l) for l in (d / "rows.jsonl").read_text().splitlines() if l.strip()]
    return d, meta, rows

def mcnemar_exact(b, c):
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    p = sum(math.comb(n, i) for i in range(k + 1)) * (0.5 ** n)
    return min(1.0, 2 * p)

def boot_ci(task_diffs, seed=42, B=5000):
    rng = random.Random(seed)
    n = len(task_diffs)
    means = sorted(sum(task_diffs[rng.randrange(n)] for _ in range(n)) / n for _ in range(B))
    return means[int(0.025 * B)], means[int(0.975 * B)]

def signflip_p(task_diffs, seed=7, P=10000):
    rng = random.Random(seed)
    obs = abs(sum(task_diffs))
    hits = 0
    for _ in range(P):
        s = abs(sum(x if rng.random() < 0.5 else -x for x in task_diffs))
        if s >= obs - 1e-12:
            hits += 1
    return (hits + 1) / (P + 1)

def analyze(label, tags, old_dirs=None):
    per_seed = []
    by_task = defaultdict(lambda: {"w": [], "n": []})
    agg = {a: {"pass": 0, "n": 0, "tokens": 0, "usd": 0.0, "wall": 0.0, "calls": 0} for a in ("weave", "native")}
    metas = []
    for tag in tags:
        d, meta, rows = load(tag)
        metas.append((d.name, meta.get("source_commit"), meta.get("source_dirty"), meta.get("seed"), meta.get("weave_config"), meta.get("planned"), len(rows)))
        w = {r["id"]: r for r in rows if r["arm"] == "weave"}
        n = {r["id"]: r for r in rows if r["arm"] == "native"}
        ids = sorted(set(w) & set(n))
        b = sum(1 for i in ids if w[i]["passed"] and not n[i]["passed"])
        c = sum(1 for i in ids if n[i]["passed"] and not w[i]["passed"])
        per_seed.append({"tag": tag, "pairs": len(ids), "weave": sum(bool(w[i]["passed"]) for i in ids),
                         "native": sum(bool(n[i]["passed"]) for i in ids), "weave_only": b, "native_only": c,
                         "mcnemar_p": mcnemar_exact(b, c)})
        for i in ids:
            by_task[i]["w"].append(int(bool(w[i]["passed"])))
            by_task[i]["n"].append(int(bool(n[i]["passed"])))
        for a, m in (("weave", w), ("native", n)):
            for r in m.values():
                agg[a]["pass"] += int(bool(r["passed"])); agg[a]["n"] += 1
                agg[a]["tokens"] += r["total_tokens"]; agg[a]["usd"] += r["usd"]
                agg[a]["wall"] += r["wall_s"]; agg[a]["calls"] += r["tool_calls"]
        errs = [r for r in rows if r.get("error")]
        per_seed[-1]["provider_errors"] = len(errs)
    tasks = sorted(by_task)
    td = [sum(by_task[t]["w"]) / len(by_task[t]["w"]) - sum(by_task[t]["n"]) / len(by_task[t]["n"]) for t in tasks]
    lo, hi = boot_ci(td)
    p = signflip_p(td)
    out = {"label": label, "tasks": len(tasks), "per_seed": per_seed, "agg": agg, "metas": metas,
           "diff": agg["weave"]["pass"] / agg["weave"]["n"] - agg["native"]["pass"] / agg["native"]["n"],
           "ci": [lo, hi], "perm_p": p}
    if old_dirs:
        old = {}
        for rep, dd in enumerate(old_dirs):
            for l in (Path(dd) / "rows.jsonl").read_text().splitlines():
                if l.strip():
                    r = json.loads(l)
                    if r["arm"] == "weave":
                        old[(r["id"], rep)] = int(bool(r["passed"]))
        new = {}
        for rep, tag in enumerate(tags):
            _, _, rows = load(tag)
            for r in rows:
                if r["arm"] == "weave":
                    new[(r["id"], rep)] = int(bool(r["passed"]))
        keys = sorted(set(old) & set(new))
        out["vs_150"] = {"pairs": len(keys), "new": sum(new[k] for k in keys), "old": sum(old[k] for k in keys),
                         "new_only": sum(1 for k in keys if new[k] and not old[k]),
                         "old_only": sum(1 for k in keys if old[k] and not new[k])}
    return out

r15_old = sorted(glob.glob("/workspace/bench-earlier/analysis/r15-recovered/*"))
r16_old = [d for d in sorted(glob.glob("/workspace/bench-earlier/analysis/r16-recovered/*")) if "long_context" in d]
res = {
    "r15": analyze("R15 lc100r15", ["-confirm-r15-rep0", "-confirm-r15-rep1"], r15_old),
    "r16": analyze("R16 lc39r16", ["-confirm-r16lc-rep0", "-confirm-r16lc-rep1"], r16_old),
}
print(json.dumps(res, indent=1, default=str))
Path("/workspace/research/confirmation_results.json").write_text(json.dumps(res, indent=1, default=str))
