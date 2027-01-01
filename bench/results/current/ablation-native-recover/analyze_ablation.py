#!/usr/bin/env python3
"""Analysis of the native+RECOVER_V3 ablation against the published Weave and native rows.
Same statistics as bench/results/current/analyze_current.py: task-resampled bootstrap (10,000, seed 2026) and exact
two-sided McNemar over all paired (task, repeat) trials."""
import glob, json, math, random
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent  # bench/results/current/ablation-native-recover
A = HERE  # ablation runs
B = HERE.parent  # published runs in bench/results/current

def rows(d):
    return [json.loads(l) for l in (Path(d) / "rows.jsonl").read_text().splitlines() if l.strip()]

def mcnemar(b, c):
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    return min(1.0, 2.0 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)

def boot(values, seed=2026, reps=10_000):
    rng = random.Random(seed)
    n = len(values)
    means = sorted(sum(values[rng.randrange(n)] for _ in range(n)) / n for _ in range(reps))
    return [means[int(0.025 * reps)], means[int(0.975 * reps) - 1]]

def empty(r):
    return "empty_turn" in str(r.get("error_type") or "")

def compare(x, y, label):
    """x minus y, paired by (task, rep)."""
    keys = sorted(set(x) & set(y))
    by_task = defaultdict(list)
    xo = yo = 0
    for k in keys:
        a, b = bool(x[k]["passed"]), bool(y[k]["passed"])
        xo += a and not b
        yo += b and not a
        by_task[k[:2]].append(int(a) - int(b))
    diffs = [sum(v) / len(v) for _, v in sorted(by_task.items())]
    px = sum(bool(x[k]["passed"]) for k in keys) / len(keys)
    py = sum(bool(y[k]["passed"]) for k in keys) / len(keys)
    return {"label": label, "pairs": len(keys), "tasks": len(by_task), "x_rate": px, "y_rate": py,
            "diff_pp": 100 * (px - py), "ci95_pp": [100 * v for v in boot(diffs)],
            "x_only": xo, "y_only": yo, "mcnemar_p": mcnemar(xo, yo)}

def agg(rs):
    return {"n": len(rs), "pass": sum(bool(r["passed"]) for r in rs),
            "tokens": sum(r["total_tokens"] for r in rs), "usd": sum(r["usd"] for r in rs),
            "calls": sum(r["agent_calls"] for r in rs), "empty": sum(empty(r) for r in rs),
            "provider_errors": sum(bool(r.get("error")) for r in rs),
            "content_filter_400": sum("usage policy" in str(r.get("error") or "") or "content_filter" in str(r.get("error") or "") for r in rs)}

def dirs(p):
    return sorted(d for d in glob.glob(p) if Path(d).is_dir())

ROUNDS = {
    "R15 GPT-5.4 mini (lc100r15, seeds 2026+2027)": {
        "pub": [dirs(str(B / "r15/*rep0"))[0], dirs(str(B / "r15/*rep1"))[0]],
        "abl": dirs(str(A / "r15/*rep0")) + dirs(str(A / "r15/*rep1")),
    },
    "R9 GPT-5.4 mini (mtb60r9, seed 2026)": {
        "pub": [dirs(str(B / "r9-gpt54mini/*"))[0]],
        "abl": dirs(str(A / "r9-gpt54mini/*")),
    },
    "R9 GPT-4.1 (mtb60r9, seed 2026)": {
        "pub": [dirs(str(B / "r9-gpt41/*"))[0]],
        "abl": dirs(str(A / "r9-gpt41/*")),
    },
}

def r16dir(base, cat, seed):
    tag = {"lc": "long_context", "mp": "miss_param", "mf": "miss_func"}[cat]
    ds = [d for d in dirs(str(base)) if f"multi_turn_{tag}-evidence" in d]
    ds = [d for d in ds if json.loads((Path(d) / "run.json").read_text())["seed"] == seed]
    return ds

for cat, label in (("lc", "long_context lc39r16"), ("mp", "miss_param mp57r16"), ("mf", "miss_func mf67r16")):
    ROUNDS[f"R16 {label} (seed 2026)"] = {"pub": r16dir(B / "r16/*", cat, 2026), "abl": r16dir(A / "r16/*", cat, 2026)}
ROUNDS["R16 overall (lc+mp+mf, seed 2026)"] = {
    "pub": sum((r16dir(B / "r16/*", c, 2026) for c in ("lc", "mp", "mf")), []),
    "abl": sum((r16dir(A / "r16/*", c, 2026) for c in ("lc", "mp", "mf")), []),
    "pooled_categories": True,
}

for cat, label in (("lc", "long_context lc39r16"), ("mp", "miss_param mp57r16"), ("mf", "miss_func mf67r16")):
    ROUNDS[f"R16 {label} (seed 2027)"] = {"pub": r16dir(B / "r16/*", cat, 2027), "abl": r16dir(A / "r16/*", cat, 2027)}
ROUNDS["R16 overall (lc+mp+mf, seed 2027)"] = {
    "pub": sum((r16dir(B / "r16/*", c, 2027) for c in ("lc", "mp", "mf")), []),
    "abl": sum((r16dir(A / "r16/*", c, 2027) for c in ("lc", "mp", "mf")), []),
}
for cat, label in (("lc", "long_context lc39r16"), ("mp", "miss_param mp57r16"), ("mf", "miss_func mf67r16")):
    ROUNDS[f"R16 {label} (pooled 2026+2027)"] = {
        "pub": sum((r16dir(B / "r16/*", cat, s) for s in (2026, 2027)), []),
        "abl": sum((r16dir(A / "r16/*", cat, s) for s in (2026, 2027)), []),
    }
ROUNDS["R16 overall (lc+mp+mf, pooled 2026+2027)"] = {
    "pub": sum((r16dir(B / "r16/*", c, s) for s in (2026, 2027) for c in ("lc", "mp", "mf")), []),
    "abl": sum((r16dir(A / "r16/*", c, s) for s in (2026, 2027) for c in ("lc", "mp", "mf")), []),
}

out = {}
for name, spec in ROUNDS.items():
    if not spec["abl"]:
        continue
    if "pooled" in name and len(spec["abl"]) != len(spec["pub"]):
        print("Skipping incomplete pooled analysis:", name, file=__import__("sys").stderr)
        continue
    weave, native, nprompt = {}, {}, {}
    health = []
    for rep, (pd, ad) in enumerate(zip(spec["pub"], spec["abl"])):
        for r in rows(pd):
            (weave if r["arm"] == "weave" else native)[(r["id"].rsplit("_", 1)[0], r["task_index"], rep)] = r
        ar = rows(ad)
        for r in ar:
            assert r["arm"] == "native" and r["native_recover_v3"] is True
            nprompt[(r["id"].rsplit("_", 1)[0], r["task_index"], rep)] = r
        meta = json.loads((Path(ad) / "run.json").read_text())
        pm = json.loads((Path(pd) / "run.json").read_text())
        pub_native_ids = sorted((t, i) for (t, i, rp) in native if rp == rep)
        health.append({"dir": Path(ad).name, "rows": len(ar), "planned": meta["planned"],
                       "not_run_budget": len(meta.get("not_run_budget") or []),
                       "seed": meta["seed"], "seed_matches_published": meta["seed"] == pm["seed"],
                       "manifest_matches_published": meta["manifest"]["hash"] == pm["manifest"]["hash"],
                       "same_ids_as_published_native": sorted((r["id"].rsplit("_", 1)[0], r["task_index"]) for r in ar) == pub_native_ids,
                       "native_recover_v3": meta.get("native_recover_v3"),
                       "source_commit": meta["source_commit"], "source_dirty": meta["source_dirty"],
                       "served_models": sorted({m for r in ar for m in r["served_models"]}),
                       "usd": sum(r["usd"] for r in ar)})
    res = {"health": health,
           "weave": agg(list(weave.values())), "native": agg(list(native.values())), "native_prompt": agg(list(nprompt.values())),
           "weave_vs_native_published": compare(weave, native, "Weave - native"),
           "weave_vs_native_prompt": compare(weave, nprompt, "Weave - native+prompt"),
           "native_prompt_vs_native": compare(nprompt, native, "native+prompt - native")}
    w, n, p = res["weave"], res["native"], res["native_prompt"]
    res["ratios_weave_over_native_prompt"] = {"tokens": w["tokens"] / p["tokens"], "cost": w["usd"] / p["usd"]}
    res["ratios_weave_over_native"] = {"tokens": w["tokens"] / n["tokens"], "cost": w["usd"] / n["usd"]}
    gap = w["pass"] - n["pass"]
    res["provider_error_details"] = {
        arm: [{"id": r["id"], "error": r["error"]} for _, r in sorted(d.items()) if r.get("error")]
        for arm, d in (("weave", weave), ("native", native), ("native_prompt", nprompt))}
    res["gap_closed_by_prompt"] = {"published_gap": gap, "prompt_gain": p["pass"] - n["pass"],
                                  "share": (p["pass"] - n["pass"]) / gap if gap else None}
    out[name] = res

(A / "analysis.json").write_text(json.dumps(out, indent=1))
for name, r in out.items():
    print("==", name)
    for h in r["health"]:
        print("  health", h)
    for arm in ("weave", "native", "native_prompt"):
        a = r[arm]
        print("  %-14s %d/%d  tokens %d  $%.4f  calls %d  empty %d  errs %d (content-filter 400: %d)" % (arm, a["pass"], a["n"], a["tokens"], a["usd"], a["calls"], a["empty"], a["provider_errors"], a["content_filter_400"]))
    for c in ("weave_vs_native_published", "weave_vs_native_prompt", "native_prompt_vs_native"):
        x = r[c]
        print("  %-24s %+.1f pp  CI [%+.1f, %+.1f]  discordant %d/%d  McNemar p=%.4f  pairs=%d" % (
            x["label"], x["diff_pp"], x["ci95_pp"][0], x["ci95_pp"][1], x["x_only"], x["y_only"], x["mcnemar_p"], x["pairs"]))
    print("  Weave/native+prompt tokens %.3fx cost %.3fx; Weave/native tokens %.3fx cost %.3fx" % (
        r["ratios_weave_over_native_prompt"]["tokens"], r["ratios_weave_over_native_prompt"]["cost"],
        r["ratios_weave_over_native"]["tokens"], r["ratios_weave_over_native"]["cost"]))
    print("  gap closed by prompt:", r["gap_closed_by_prompt"])
    for arm, errs in r["provider_error_details"].items():
        for e in errs:
            print("  provider error", arm, e["id"], e["error"])
