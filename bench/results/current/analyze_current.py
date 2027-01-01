#!/usr/bin/env python3
"""Complete analysis for the current benchmark suite."""
import glob, json, math, random
from collections import Counter, defaultdict
from pathlib import Path

PRICES = {"gpt-4.1": (2.00, 8.00, 0.50), "gpt-5.4-mini": (0.75, 4.50, 0.075)}

def usd_from_tokens(model: str, t: dict) -> float:
    i, o, c = PRICES["gpt-5.4-mini" if "mini" in model else "gpt-4.1"]
    inp = t.get("input", 0) or 0
    cached = t.get("cached", 0) or 0
    out = t.get("output", 0) or 0
    return ((inp - cached) * i + cached * c + out * o) / 1e6

def load_rows(d: Path):
    return [json.loads(l) for l in (d / "rows.jsonl").read_text().splitlines() if l.strip()]

def wilson(k: int, n: int, z: float = 1.96):
    if n == 0:
        return (0.0, 0.0)
    p = k / n
    den = 1 + z * z / n
    cen = p + z * z / (2 * n)
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n))
    return (cen - half) / den, (cen + half) / den

def mcnemar_exact(b: int, c: int) -> float:
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    return min(1.0, 2.0 * sum(math.comb(n, i) for i in range(k + 1)) / (2 ** n))

def boot_ci(values, seed=2026, reps=10_000):
    rng = random.Random(seed)
    n = len(values)
    means = sorted(sum(values[rng.randrange(n)] for _ in range(n)) / n for _ in range(reps))
    return means[int(0.025 * reps)], means[int(0.975 * reps) - 1]

def analyze_confirm9(d: Path):
    meta = json.loads((d / "run.json").read_text())
    rows = load_rows(d)
    out = {"dir": d.name, "model": meta["model"], "rows": len(rows), "workers": meta.get("workers"), "modes": {}}
    total_usd = 0.0
    for mode in ("weave_compact", "native"):
        rs = [r for r in rows if r["mode"] == mode]
        passes = sum(1 for r in rs if r["passed"])
        lo, hi = wilson(passes, len(rs))
        walls = [r["wall_s"] for r in rs]
        mean_wall = sum(walls) / len(walls)
        med_wall = sorted(walls)[len(walls) // 2]
        toks = sum(r.get("total_tokens", 0) for r in rs)
        usd = sum(usd_from_tokens(r["model"], r["tokens"]) for r in rs)
        total_usd += usd
        errs = sum(1 for r in rs if str(r.get("status", "")).startswith("provider") or r.get("error_detail"))
        out["modes"][mode] = {
            "pass": passes, "n": len(rs), "wilson": [lo, hi],
            "mean_wall": mean_wall, "med_wall": med_wall,
            "tokens": toks, "usd": usd, "errs": errs,
        }
    # Check git_review write errors
    git_info = {}
    for r in rows:
        t = r.get("task", "")
        if "git_review" in t:
            git_info.setdefault(t, {"weave_compact": [], "native": []})[r["mode"]].append(
                (r["passed"], r.get("answer_ok"), r.get("state_ok"), r.get("unexpected_writes"), r.get("missing_writes"))
            )
    out["total_usd"] = total_usd
    out["git_review"] = git_info
    return out

def analyze_bfcl_runs(run_specs):
    """run_specs: list of (rep_idx, Path)."""
    by_task = defaultdict(lambda: {"weave": [], "native": []})
    per_rep = []
    agg = {a: {"pass": 0, "n": 0, "tokens": 0, "usd": 0.0, "empty": 0, "errs": 0} for a in ("weave", "native")}
    run_health = []
    all_pairs = []
    for rep, d in run_specs:
        meta = json.loads((d / "run.json").read_text())
        rows = load_rows(d)
        not_run = len(meta.get("not_run_budget") or [])
        errs = [r for r in rows if r.get("error")]
        served = sorted({m for r in rows for m in (r.get("served_models") or [])})
        run_health.append({
            "dir": d.name, "rep": rep, "planned": meta.get("planned"), "rows": len(rows),
            "not_run_budget": not_run, "provider_errors": len(errs),
            "weave_config": meta.get("weave_config"), "served_models": served,
            "usd": sum(r["usd"] for r in rows),
        })
        by_id = defaultdict(dict)
        for r in rows:
            cat = r["id"].rsplit("_", 1)[0]
            by_id[(cat, r["task_index"])][r["arm"]] = r
        wo = no = wp = np_ = pairs = 0
        for tid, arms in sorted(by_id.items()):
            if "weave" not in arms or "native" not in arms:
                continue
            w, n = arms["weave"], arms["native"]
            pairs += 1
            wp += int(bool(w["passed"]))
            np_ += int(bool(n["passed"]))
            if w["passed"] and not n["passed"]:
                wo += 1
            if n["passed"] and not w["passed"]:
                no += 1
            by_task[tid]["weave"].append(int(bool(w["passed"])))
            by_task[tid]["native"].append(int(bool(n["passed"])))
            all_pairs.append((tid, rep, w, n))
            for arm, r in (("weave", w), ("native", n)):
                agg[arm]["pass"] += int(bool(r["passed"]))
                agg[arm]["n"] += 1
                agg[arm]["tokens"] += r["total_tokens"]
                agg[arm]["usd"] += r["usd"]
                if "empty_turn" in str(r.get("error_type") or ""):
                    agg[arm]["empty"] += 1
                if r.get("error"):
                    agg[arm]["errs"] += 1
        per_rep.append({"rep": rep, "dir": d.name, "pairs": pairs, "weave": wp, "native": np_, "w_only": wo, "n_only": no, "mcnemar_p": mcnemar_exact(wo, no)})

    tasks = sorted(by_task)
    task_diffs = [sum(by_task[t]["weave"]) / len(by_task[t]["weave"]) - sum(by_task[t]["native"]) / len(by_task[t]["native"]) for t in tasks]
    ci_lo, ci_hi = boot_ci(task_diffs)
    wo_all = sum(1 for _, _, w, n in all_pairs if w["passed"] and not n["passed"])
    no_all = sum(1 for _, _, w, n in all_pairs if n["passed"] and not w["passed"])
    w_wil = wilson(agg["weave"]["pass"], agg["weave"]["n"])
    n_wil = wilson(agg["native"]["pass"], agg["native"]["n"])
    return {
        "tasks": len(tasks),
        "pairs": len(all_pairs),
        "agg": agg,
        "w_wilson": w_wil, "n_wilson": n_wil,
        "diff": agg["weave"]["pass"] / agg["weave"]["n"] - agg["native"]["pass"] / agg["native"]["n"],
        "boot_ci": [ci_lo, ci_hi],
        "mcnemar_all": {"w_only": wo_all, "n_only": no_all, "p": mcnemar_exact(wo_all, no_all)},
        "tok_pct_diff": 100.0 * (agg["weave"]["tokens"] - agg["native"]["tokens"]) / agg["native"]["tokens"],
        "cost_ratio": agg["weave"]["usd"] / agg["native"]["usd"],
        "total_usd": agg["weave"]["usd"] + agg["native"]["usd"],
        "per_rep": per_rep,
        "health": run_health,
    }

def main():
    root = Path(__file__).resolve().parent
    def find_one(pat):
        ms = sorted(Path(p) for p in glob.glob(str(root / pat)))
        assert len(ms) == 1, f"Expected 1 match for {pat}, got {ms}"
        return ms[0]

    c9_41 = analyze_confirm9(find_one("confirm9/*gpt-4.1*current-azure"))
    c9_mini = analyze_confirm9(find_one("confirm9/*gpt-5.4-mini*current-azure-w4"))
    r9_41 = analyze_bfcl_runs([(0, find_one("r9-gpt41/*current-r9-mtb60"))])
    r9_mini = analyze_bfcl_runs([(0, find_one("r9-gpt54mini/*current-r9-mtb60"))])
    r15 = analyze_bfcl_runs([
        (0, find_one("r15/*current-r15-rep0")),
        (1, find_one("r15/*current-r15-rep1")),
    ])
    r16_lc = analyze_bfcl_runs([
        (0, find_one("r16/*current-r16-lc-rep0")),
        (1, find_one("r16/*current-r16-lc-rep1")),
    ])
    r16_mp = analyze_bfcl_runs([
        (0, find_one("r16/*current-r16-mp-rep0")),
        (1, find_one("r16/*current-r16-mp-rep1")),
    ])
    r16_mf = analyze_bfcl_runs([
        (0, find_one("r16/*current-r16-mf-rep0")),
        (1, find_one("r16/*current-r16-mf-rep1")),
    ])
    r16_all = analyze_bfcl_runs([
        (0, find_one("r16/*current-r16-lc-rep0")),
        (1, find_one("r16/*current-r16-lc-rep1")),
        (0, find_one("r16/*current-r16-mp-rep0")),
        (1, find_one("r16/*current-r16-mp-rep1")),
        (0, find_one("r16/*current-r16-mf-rep0")),
        (1, find_one("r16/*current-r16-mf-rep1")),
    ])

    summary = {
        "c9_41": c9_41, "c9_mini": c9_mini,
        "r9_41": r9_41, "r9_mini": r9_mini,
        "r15": r15,
        "r16_all": r16_all, "r16_lc": r16_lc, "r16_mp": r16_mp, "r16_mf": r16_mf,
        "total_usd": c9_41["total_usd"] + c9_mini["total_usd"] + r9_41["total_usd"] + r9_mini["total_usd"] + r15["total_usd"] + r16_all["total_usd"],
    }
    (root / "analysis_current.json").write_text(json.dumps(summary, indent=2))
    print(f"TOTAL SPEND: ${summary['total_usd']:.4f}")
    print("--- CONFIRM9 ---")
    for name, c in [("GPT-4.1", c9_41), ("GPT-5.4 mini", c9_mini)]:
        w, n = c["modes"]["weave_compact"], c["modes"]["native"]
        print(f"{name}: Weave {w['pass']}/{w['n']} (wall {w['mean_wall']:.2f}s, ${w['usd']:.4f}, errs {w['errs']}) vs Native {n['pass']}/{n['n']} (wall {n['mean_wall']:.2f}s, ${n['usd']:.4f}, errs {n['errs']}) | cost ratio {w['usd']/n['usd']:.2f}x")
    print("--- BFCL ---")
    for name, b in [("R9 GPT-4.1", r9_41), ("R9 mini", r9_mini), ("R15", r15), ("R16 ALL", r16_all), ("R16 lc", r16_lc), ("R16 mp", r16_mp), ("R16 mf", r16_mf)]:
        w, n = b["agg"]["weave"], b["agg"]["native"]
        lo, hi = b["boot_ci"]
        print(f"{name}: Weave {w['pass']}/{w['n']} ({100*w['pass']/w['n']:.1f}%) vs Native {n['pass']}/{n['n']} ({100*n['pass']/n['n']:.1f}%) | diff {100*b['diff']:+.1f} pp (95% CI {100*lo:+.1f} to {100*hi:+.1f}) | McNemar p={b['mcnemar_all']['p']:.4f} (w_only={b['mcnemar_all']['w_only']}, n_only={b['mcnemar_all']['n_only']}) | tok {b['tok_pct_diff']:+.1f}% | cost {b['cost_ratio']:.2f}x (${b['total_usd']:.4f}) | empty {w['empty']} vs {n['empty']} | errs {w['errs']} vs {n['errs']}")

if __name__ == "__main__":
    main()
