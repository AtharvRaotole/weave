"""Figures and tables for benchmark v4, computed only from committed results.

    python bench/v4/charts.py
    python bench/v4/charts.py --tokens-vs-calls

Reads bench/results/v4/runs.json (label -> run directory under bench/results/v4 or v5) and each run's
rows.jsonl, and writes assets/benchmark-v4*.{svg,png}, assets/benchmark-v5*.{svg,png} and
docs/paper/results-tables.md. No number is typed in by hand.
"""

from __future__ import annotations

import json
import logging
import statistics
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from bench.v4 import stats  # noqa: E402

RESULTS = ROOT / "bench/results/v4"
ASSETS = ROOT / "assets"
TABLES = ROOT / "docs/paper/results-tables.md"
BLUE, GREY = "#2457d6", "#a3a9b4"


def load(run):
    d = RESULTS / run
    for newer in ("v5", "v6", "v7", "v8", "v9", "v10"):
        if not d.exists():
            d = ROOT / "bench/results" / newer / run
    rows = [json.loads(line) for line in (d / "rows.jsonl").read_text().splitlines() if line.strip()]
    return json.loads((d / "run.json").read_text()), rows


def sel(rows, **kw):
    return [r for r in rows if all(r[k] == v for k, v in kw.items())]


def fmt_ci(ci, nd=2):
    return f"[{ci[0]:.{nd}f}, {ci[1]:.{nd}f}]" if ci else "n/a"


def headline(runs, suite="held_out"):
    """One row per (model, latency): pass rates, means, paired differences."""
    out = []
    for label, run in runs.get(suite, {}).items():
        meta, rows = load(run)
        for lat in sorted({r["latency_ms"] for r in rows}, reverse=True):
            g = [r for r in sel(rows, latency_ms=lat) if r["mode"] in ("weave", "native")]
            dw, dn = stats.describe(sel(g, mode="weave")), stats.describe(sel(g, mode="native"))
            out.append({
                "label": label, "latency": lat, "meta": meta, "weave": dw, "native": dn,
                "turns": stats.paired(g, lambda r: r["turns"]), "wall": stats.paired(g, lambda r: r["wall_s"], 1),
                "tokens": stats.paired(g, lambda r: r["total_tokens"], 2), "mcnemar": stats.mcnemar_exact(g),
                "spent": sum(r["total_tokens"] for r in rows) if lat == max(r["latency_ms"] for r in rows) else 0,
            })
    return out


def families(runs, lat=200.0, suite="held_out", modes=("weave", "native")):
    """Per model and family: mean turns, wall, tokens per mode, and pass counts."""
    out = {}
    for label, run in runs.get(suite, {}).items():
        _, rows = load(run)
        rows = sel(rows, latency_ms=lat)
        for fam in sorted({r["family"] for r in rows}):
            for mode in modes:
                g = sel(rows, family=fam, mode=mode)
                if g:
                    out[(label, fam, mode)] = {
                        "n": len(g), "passed": sum(r["passed"] for r in g),
                        "turns": statistics.fmean(r["turns"] for r in g),
                        "wall": statistics.fmean(r["wall_s"] for r in g),
                        "exec": statistics.fmean(r["exec_s"] for r in g),
                        "tokens": statistics.fmean(r["total_tokens"] for r in g),
                        "wall_net": statistics.fmean(r["wall_s"] - r["retry_wait_s"] for r in g)}
    return out


def family_table(fams, title, wall="wall"):
    lines = ["", title, "",
             "| model | family | pass W / N | turns W / N | wall s W / N | script/tool exec s W / N | tokens W / N |",
             "|---|---|---|---|---|---|---|"]
    for (label, fam, mode), v in fams.items():
        if mode != "weave" or (label, fam, "native") not in fams:
            continue
        n = fams[(label, fam, "native")]
        lines.append(f"| {label} | {fam} | {v['passed']}/{v['n']} / {n['passed']}/{n['n']} | {v['turns']:.2f} / {n['turns']:.2f} | "
                     f"{v[wall]:.2f} / {n[wall]:.2f} | {v['exec']:.2f} / {n['exec']:.2f} | {v['tokens']:.0f} / {n['tokens']:.0f} |")
    return lines


def as_native(rows, mode):
    """Rows of `mode` relabelled `native`, so stats.paired compares Weave with that arm."""
    return [dict(r, mode="native") for r in rows if r["mode"] == mode] + [r for r in rows if r["mode"] == "weave"]


WRITE_LOOPS = ("triage", "notify_gold")


def footprint_section(runs):
    """F1/F2/F3 on confirm2: execution time on write-loop families, Weave vs native and vs weave_nofp."""
    lines, data = [], {}
    entries = runs.get("confirm2", {})
    if not entries:
        return lines, data
    lines += ["", "## Footprint-aware ordering on `confirm2` (write-loop families: triage, notify_gold; 200 ms)", "",
              "Ratios are geometric means of paired (task, repeat) `exec_s` with 95% cluster-bootstrap CIs.", "",
              "| model | exec s W / native / W-no-footprints | W / native [95% CI] | W / W-no-footprints [95% CI] | pass W / native / no-fp (whole suite) |",
              "|---|---|---|---|---|"]
    for label, run in entries.items():
        _, rows = load(run)
        wl = [r for r in rows if r["family"] in WRITE_LOOPS]
        m = {mode: statistics.fmean(r["exec_s"] for r in wl if r["mode"] == mode) for mode in ("weave", "native", "weave_nofp")
             if any(r["mode"] == mode for r in wl)}
        vs_n = stats.paired(wl, lambda r: r["exec_s"], 3)
        vs_fp = stats.paired(as_native(wl, "weave_nofp"), lambda r: r["exec_s"], 4) if "weave_nofp" in m else None
        p = {mode: f"{sum(r['passed'] for r in rows if r['mode'] == mode)}/{sum(r['mode'] == mode for r in rows)}"
             for mode in ("weave", "native", "weave_nofp")}
        data[label] = {"exec": m, "vs_native": vs_n, "vs_nofp": vs_fp}
        lines.append(f"| {label} | {m.get('weave', 0):.2f} / {m.get('native', 0):.2f} / {m.get('weave_nofp', float('nan')):.2f} | "
                     f"{vs_n['ratio_gm']:.2f} {fmt_ci(vs_n['ratio_gm_ci95'])} | "
                     + (f"{vs_fp['ratio_gm']:.2f} {fmt_ci(vs_fp['ratio_gm_ci95'])}" if vs_fp else "n/a")
                     + f" | {p['weave']} / {p['native']} / {p['weave_nofp']} |")
    return lines, data


def echo_section(runs):
    """E1: Weave scripts whose last statement is a bare expression, and what they got back."""
    import ast
    lines = ["", "## Final-expression echo on `confirm2` (E1)", "",
             "| model | Weave scripts | ending in a bare expression | of those, got 'printed nothing' |", "|---|---|---|---|"]
    for label, run in runs.get("confirm2", {}).items():
        _, rows = load(run)
        total = bare = empty = 0
        for r in rows:
            if not r["mode"].startswith("weave"):
                continue
            for s in r["scripts_log"]:
                total += 1
                try:
                    body = ast.parse(s["source"]).body
                except SyntaxError:
                    continue
                if body and isinstance(body[-1], ast.Expr) and not (
                        isinstance(body[-1].value, ast.Call) and getattr(body[-1].value.func, "id", "") == "print"):
                    bare += 1
                    empty += "printed nothing" in s["output"]
        lines.append(f"| {label} | {total} | {bare} | {empty} |")
    return lines


SUGAR_MESSAGES = ("comprehensions are not supported", "`lambda` is not supported", "`def` is not supported",
                  "list has no method `sort`")


def static_section(runs, suites=("confirm3", "real2")):
    """S1: every Weave script that failed the static check on the round-3 suites, by message."""
    import re
    lines = ["", "## Static-check failures in Weave scripts, round 3 (S1)", "",
             "Every Weave script on `confirm3` and `real2` that the static check rejected, counted by message "
             "(line numbers stripped). The round-2 messages for `def`, `lambda`, comprehensions and `list.sort` "
             "no longer exist in the engine; any count against them would refute S1.", "",
             "| model | suite | Weave scripts | rejected by the static check | sugar rejections (round-2 messages) | messages |",
             "|---|---|---|---|---|---|"]
    for suite in suites:
        for label, run in runs.get(suite, {}).items():
            _, rows = load(run)
            total = rejected = sugar = 0
            msgs = {}
            for r in rows:
                if not r["mode"].startswith("weave"):
                    continue
                for sc in r["scripts_log"]:
                    total += 1
                    out = sc["output"]
                    if "did not pass the static check" not in out:
                        continue
                    rejected += 1
                    sugar += any(m in out for m in SUGAR_MESSAGES)
                    for m in re.findall(r"L\d+:C\d+: ([^\n]+)", out):
                        m = m.split(" hint:")[0].strip()
                        msgs[m] = msgs.get(m, 0) + 1
            listed = "; ".join(f"{k} ({v})" for k, v in sorted(msgs.items(), key=lambda kv: -kv[1])) or "none"
            lines.append(f"| {label} | {suite} | {total} | {rejected} | {sugar} | {listed.replace('|', '/')} |")
    return lines


def headline_net(runs, suite):
    """Like headline, with wall time net of provider waits (free-tier pacing, retries)."""
    out = []
    for label, run in runs.get(suite, {}).items():
        meta, rows = load(run)
        g = [r for r in rows if r["mode"] in ("weave", "native")]
        out.append({"label": label, "latency": rows[0]["latency_ms"] if rows else 0, "meta": meta,
                    "weave": stats.describe(sel(g, mode="weave")), "native": stats.describe(sel(g, mode="native")),
                    "turns": stats.paired(g, lambda r: r["turns"]),
                    "wall": stats.paired(g, lambda r: r["wall_s"] - r["retry_wait_s"], 1),
                    "tokens": stats.paired(g, lambda r: r["total_tokens"], 2), "mcnemar": stats.mcnemar_exact(g),
                    "statuses": sorted({r["status"] for r in rows}), "n": len(rows)})
    return out


def round4_section(runs):
    """Round 4 (Addendum 4): confirm4 headline and by family, G1 (no runaway), G2 (git_review), A1 (accounting)."""
    c4 = headline_net(runs, "confirm4")
    if not c4:
        return []
    lines = ["", "## Real services, round 4 (`confirm4`: fresh seeds; Weave arm sends one script per turn)", "",
             "Weave arm: `parallel_tool_calls: false` (`WeaveTool.request_options`), declared in Addendum 4; native "
             "arm unchanged. No injected latency; wall time is net of provider waits (zero here).", ""]
    lines += [x.replace(" 0 ms |", " real |") for x in headline_table(c4)]
    lines += ["", "### G1, G2 and A1", "",
              "| model | Weave incomplete (G1) | git_review pass W / N | git_review wall s W / N | git_review Δ wall s [95% CI] | provider errors with 0 tokens but billed usage (A1) |",
              "|---|---|---|---|---|---|"]
    for label, run in runs["confirm4"].items():
        _, rows = load(run)
        inc = sum(r["status"] == "provider_error:incomplete" for r in rows if r["mode"] == "weave")
        g = [r for r in rows if r["family"] == "git_review"]
        w, n = sel(g, mode="weave"), sel(g, mode="native")
        d = stats.paired(g, lambda r: r["wall_s"] - r["retry_wait_s"], 5)
        bad = sum(r["status"].startswith("provider_error") and r["total_tokens"] == 0 and r.get("billed_on_error")
                  for r in rows)
        lines.append(f"| {label} | {inc} | {sum(r['passed'] for r in w)}/{len(w)} / {sum(r['passed'] for r in n)}/{len(n)} | "
                     f"{statistics.fmean(r['wall_s'] for r in w):.2f} / {statistics.fmean(r['wall_s'] for r in n):.2f} | "
                     f"{d['mean_diff']:+.2f} {fmt_ci(d['mean_diff_ci95'])} | {bad} |")
    lines += family_table(families(runs, 0.0, "confirm4"), "### `confirm4` by family (mean per trial)")
    lines += ["", "### Unrecorded spend in rounds 1–3 (disclosed, not re-derived)", "",
              "Rows that ended `provider_error:incomplete` before round 4 recorded 0 tokens for the incomplete request; "
              "their ledgers did not keep its usage. Each such request was billed its full 4,096 output tokens plus its "
              "input (about 0.9–1.0k on a first turn).", "",
              "| suite | model | rows | recorded tokens of the failed request | billed at least |", "|---|---|---|---|---|"]
    for suite, entries in runs.items():
        if suite in ("confirm4", "dev_round4", "confirm5", "tau_retail", "dev_round5"):
            continue
        for label, run in entries.items():
            _, rows = load(run)
            k = sum(r["status"] == "provider_error:incomplete" and "billed_on_error" not in r for r in rows)
            if k:
                lines.append(f"| {suite} | {label} | {k} | 0 | {k * 4096:,} output tokens |")
    return lines


def relabel(rows, a, b):
    """Rows of arm `a` as 'weave' and arm `b` as 'native', so stats.paired compares a with b."""
    return [dict(r, mode="weave") for r in rows if r["mode"] == a] + [dict(r, mode="native") for r in rows if r["mode"] == b]


def compare(rows, a, b, wall=lambda r: r["wall_s"] - r["retry_wait_s"]):
    g = relabel(rows, a, b)
    return {"a": stats.describe(sel(g, mode="weave")), "b": stats.describe(sel(g, mode="native")),
            "turns": stats.paired(g, lambda r: r["turns"]), "wall": stats.paired(g, wall, 1),
            "tokens": stats.paired(g, lambda r: r["total_tokens"], 2), "mcnemar": stats.mcnemar_exact(g),
            "incomplete": {arm: sum(r["status"] == "provider_error:incomplete" for r in rows if r["mode"] == arm) for arm in (a, b)}}


def ptc_section(runs):
    """Round 5 (Addendum 5): symmetric parallel_tool_calls ablation on confirm5."""
    entries = runs.get("confirm5", {})
    if not entries:
        return []
    lines = ["", "## `parallel_tool_calls` ablation, round 5 (`confirm5`: fresh seeds, real services, 1 repeat)", "",
             "Each row compares arm A with arm B on the same 10 tasks. `weave` = Weave with parallel calls off (product "
             "default), `weave_ptc` = Weave with them on, `native` = native with them on (rounds 1–4), `native_noptc` = "
             "native with them off.", "",
             "| model | A vs B | pass A / B | McNemar p | turns A / B | Δ turns [95% CI] | wall s A / B | Δ wall s [95% CI] | token ratio A/B [95% CI] | incomplete A / B |",
             "|---|---|---|---|---|---|---|---|---|---|"]
    pairs = (("native_noptc", "native", "P1: native off vs on"), ("weave_ptc", "weave", "P2: Weave on vs off"),
             ("weave", "native_noptc", "P3: Weave vs native, both off"), ("weave_ptc", "native", "P3: Weave vs native, both on"),
             ("weave", "native", "round-4 settings: Weave off vs native on"))
    for label, run in entries.items():
        _, rows = load(run)
        for a, b, name in pairs:
            c = compare(rows, a, b)
            A, B = c["a"], c["b"]
            lines.append(f"| {label} | {name} | {A['passed']}/{A['trials']} / {B['passed']}/{B['trials']} | {c['mcnemar']['p']:.3f} | "
                         f"{A['mean_turns']:.2f} / {B['mean_turns']:.2f} | {c['turns']['mean_diff']:+.2f} {fmt_ci(c['turns']['mean_diff_ci95'])} | "
                         f"{A['mean_wall_s']:.2f} / {B['mean_wall_s']:.2f} | {c['wall']['mean_diff']:+.2f} {fmt_ci(c['wall']['mean_diff_ci95'])} | "
                         f"{c['tokens']['ratio_gm']:.2f} {fmt_ci(c['tokens']['ratio_gm_ci95'])} | {c['incomplete'][a]} / {c['incomplete'][b]} |")
    return lines


def tau_rows(run):
    """tau-bench rows in the shape stats.* expects."""
    meta, rows = load(run)
    out = []
    for r in rows:
        out.append(dict(r, task=r["task_index"], mode=r["arm"], turns=r["agent_calls"], retry_wait_s=0.0,
                        answer_ok=r["passed"], state_ok=r["passed"], unexpected_writes=0, duplicate_writes=0,
                        tokens={**{k: r["agent_tokens"][k] + r["user_tokens"][k] for k in ("input", "output", "cached", "reasoning")}},
                        unknown_usage_turns=0, backend_calls=len(r["tool_actions"]), script_errors=(r.get("weave") or {}).get("script_errors", 0)))
    return meta, out


def tau_pooled(runs, key):
    """Rows of every model in `runs[key]`, tasks keyed by model so the bootstrap resamples (model, task) pairs."""
    out = []
    for label, run in runs.get(key, {}).items():
        _, rows = tau_rows(run)
        out += [dict(r, task=f"{label}:{r['task']}") for r in rows]
    return out


# OpenAI list prices, $ per 1M tokens: (uncached input, output, cached input). Output includes reasoning tokens.
PRICES = {"gpt-4.1": (2.00, 8.00, 0.50), "gpt-5.4-mini": (0.75, 4.50, 0.075)}


def usd(model, t):
    """List-price dollars for one usage record {input, output, cached} (input includes cached)."""
    i, o, c = PRICES["gpt-5.4-mini" if "mini" in model else "gpt-4.1"]
    return ((t["input"] - t["cached"]) * i + t["cached"] * c + t["output"] * o) / 1e6


def trial_usd(r):
    return usd(r["model"], r["agent_tokens"]) + usd(r.get("user_model") or "gpt-4.1", r["user_tokens"])


def host_s(r):
    """Wall time not spent waiting on a metered model call (agent or user simulator): host and tool time."""
    return r["wall_s"] - r["agent_llm_s"] - r["user_llm_s"]


def tau_cost_lines(runs, key):
    """Token split, list-price cost and host time per arm, per model and pooled."""
    entries = runs.get(key, {})
    groups = [(label, tau_rows(run)[1]) for label, run in entries.items()]
    if len(groups) > 1:
        groups.append(("**pooled**", tau_pooled(runs, key)))
    lines = ["", "Cost at OpenAI list prices ($ per 1M tokens: GPT-4.1 2.00 input / 0.50 cached input / 8.00 output; "
             "GPT-5.4 mini 0.75 / 0.075 / 4.50; the user simulator is GPT-4.1 in every run), and host time "
             "(wall time minus metered model time):", "",
             "| model | $ per task W / N | $ ratio W/N [95% CI] | $ total W / N | input (cached) per trial W / N | output per trial W / N | host s W / N | Δ host s [95% CI] |",
             "|---|---|---|---|---|---|---|---|"]
    for label, rows in groups:
        if not rows:
            continue
        c, h = stats.paired(rows, trial_usd, 3), stats.paired(rows, host_s, 4)
        by = {m: [r for r in rows if r["mode"] == m] for m in ("weave", "native")}
        if not by["weave"] or not by["native"] or c is None:
            continue
        mean = lambda m, f: statistics.fmean(f(r) for r in by[m])
        tok = lambda m, k: mean(m, lambda r: r["agent_tokens"][k] + r["user_tokens"][k])
        lines.append(f"| {label} | {mean('weave', trial_usd):.4f} / {mean('native', trial_usd):.4f} | "
                     f"{c['ratio_gm']:.2f} {fmt_ci(c['ratio_gm_ci95'])} | "
                     f"{sum(map(trial_usd, by['weave'])):.2f} / {sum(map(trial_usd, by['native'])):.2f} | "
                     f"{tok('weave', 'input'):.0f} ({tok('weave', 'cached'):.0f}) / {tok('native', 'input'):.0f} ({tok('native', 'cached'):.0f}) | "
                     f"{tok('weave', 'output'):.0f} / {tok('native', 'output'):.0f} | "
                     f"{mean('weave', host_s):.2f} / {mean('native', host_s):.2f} | {h['mean_diff']:+.2f} {fmt_ci(h['mean_diff_ci95'])} |")
    return lines


def tau_section(runs, key="tau_retail", title=None, note=None):
    """tau-bench retail, Weave arm vs tau-bench's own ToolCallingAgent (round 5: Addendum 5; round 6: Addendum 6)."""
    entries = runs.get(key, {})
    if not entries:
        return []
    title = title or "## tau-bench retail, round 5 (`retail_test7`: 7 test-split tasks, 1 repeat; external benchmark)"
    note = note or ("Both arms send `parallel_tool_calls: false`. Turns = agent model calls; tokens = agent + user simulator. "
                    "n = 7 pairs per model: every CI below is wide, and none of these differences is significant unless its CI "
                    "excludes 0 (or 1).")
    lines = ["", title, "",
             "tau-bench (Sierra, MIT) at commit `59a200c`, unmodified: its tasks, user simulator (GPT-4.1), tools and grader. "
             "Native arm = tau-bench's `ToolCallingAgent`; Weave arm = the same loop with one `run_weave` tool. " + note, "",
             "| model | pass W / N | McNemar p | agent calls W / N | Δ agent calls [95% CI] | wall s W / N | Δ wall s [95% CI] | tokens W / N | token ratio [95% CI] | agent tokens W / N | trials not run (budget) |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    for label, run in entries.items():
        meta, rows = tau_rows(run)
        w, n = stats.describe(sel(rows, mode="weave")), stats.describe(sel(rows, mode="native"))
        t, wa, tk = (stats.paired(rows, lambda r: r["turns"]), stats.paired(rows, lambda r: r["wall_s"], 1),
                     stats.paired(rows, lambda r: r["total_tokens"], 2))
        mc = stats.mcnemar_exact(rows)
        at = {m: statistics.fmean(r["agent_total_tokens"] for r in rows if r["mode"] == m) for m in ("weave", "native")}
        lines.append(f"| {label} | {w['passed']}/{w['trials']} / {n['passed']}/{n['trials']} | {mc['p']:.3f} | "
                     f"{w['mean_turns']:.2f} / {n['mean_turns']:.2f} | {t['mean_diff']:+.2f} {fmt_ci(t['mean_diff_ci95'])} | "
                     f"{w['mean_wall_s']:.1f} / {n['mean_wall_s']:.1f} | {wa['mean_diff']:+.2f} {fmt_ci(wa['mean_diff_ci95'])} | "
                     f"{w['mean_tokens']:.0f} / {n['mean_tokens']:.0f} | {tk['ratio_gm']:.2f} {fmt_ci(tk['ratio_gm_ci95'])} | "
                     f"{at['weave']:.0f} / {at['native']:.0f} | {meta['planned'] - len(rows)} |")
    if len(entries) > 1:
        rows = tau_pooled(runs, key)
        w, n = stats.describe(sel(rows, mode="weave")), stats.describe(sel(rows, mode="native"))
        t, wa, tk = (stats.paired(rows, lambda r: r["turns"]), stats.paired(rows, lambda r: r["wall_s"], 1),
                     stats.paired(rows, lambda r: r["total_tokens"], 2))
        mc = stats.mcnemar_exact(rows)
        at = {m: statistics.fmean(r["agent_total_tokens"] for r in rows if r["mode"] == m) for m in ("weave", "native")}
        lines.append(f"| **pooled** | {w['passed']}/{w['trials']} / {n['passed']}/{n['trials']} | {mc['p']:.3f} | "
                     f"{w['mean_turns']:.2f} / {n['mean_turns']:.2f} | {t['mean_diff']:+.2f} {fmt_ci(t['mean_diff_ci95'])} | "
                     f"{w['mean_wall_s']:.1f} / {n['mean_wall_s']:.1f} | {wa['mean_diff']:+.2f} {fmt_ci(wa['mean_diff_ci95'])} | "
                     f"{w['mean_tokens']:.0f} / {n['mean_tokens']:.0f} | {tk['ratio_gm']:.2f} {fmt_ci(tk['ratio_gm_ci95'])} | "
                     f"{at['weave']:.0f} / {at['native']:.0f} | |")
    lines += tau_cost_lines(runs, key)
    lines += ["", "Weave script errors per trial (errors / scripts / tool calls inside scripts):", ""]
    for label, run in entries.items():
        _, rows = tau_rows(run)
        wr = [r for r in rows if r["mode"] == "weave"]
        if wr:
            e = sum((r.get("weave") or {}).get("script_errors", 0) for r in wr)
            sc = sum((r.get("weave") or {}).get("scripts", 0) for r in wr)
            tc = sum((r.get("weave") or {}).get("tool_calls", 0) for r in wr)
            lines.append(f"- {label}: {e / len(wr):.2f} errors per trial ({e} of {sc} scripts; {tc / max(1, sc):.2f} tool calls per script)")
    lines += ["", "### Per task (reward W / N, agent calls W / N, Weave scripts / tool calls inside them)", "",
              "| model | task | reward W / N | agent calls W / N | tool actions W / N | Weave scripts | Weave script errors |", "|---|---|---|---|---|---|---|"]
    for label, run in entries.items():
        _, rows = tau_rows(run)
        for t in sorted({r["task"] for r in rows}):
            w = next((r for r in rows if r["task"] == t and r["mode"] == "weave"), None)
            n = next((r for r in rows if r["task"] == t and r["mode"] == "native"), None)
            if w and n:
                lines.append(f"| {label} | {t} | {w['reward']:.0f} / {n['reward']:.0f} | {w['turns']} / {n['turns']} | "
                             f"{len(w['tool_actions'])} / {len(n['tool_actions'])} | {(w.get('weave') or {}).get('scripts', 0)} | "
                             f"{(w.get('weave') or {}).get('script_errors', 0)} |")
    return lines


def headline_table(head):
    lines = ["| model | latency | pass weave | pass native | McNemar p | turns W / N | Δ turns [95% CI] | wall s W / N | Δ wall s [95% CI] | tokens W / N | token ratio [95% CI] |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    for h in head:
        w, n = h["weave"], h["native"]
        lines.append(
            f"| {h['label']} | {h['latency']:.0f} ms | {w['passed']}/{w['trials']} {fmt_ci(w['pass_wilson95'])} | "
            f"{n['passed']}/{n['trials']} {fmt_ci(n['pass_wilson95'])} | {h['mcnemar']['p']:.3f} | "
            f"{w['mean_turns']:.2f} / {n['mean_turns']:.2f} | {h['turns']['mean_diff']:+.2f} {fmt_ci(h['turns']['mean_diff_ci95'])} | "
            f"{w['mean_wall_s']:.2f} / {n['mean_wall_s']:.2f} | {h['wall']['mean_diff']:+.2f} {fmt_ci(h['wall']['mean_diff_ci95'])} | "
            f"{w['mean_tokens']:.0f} / {n['mean_tokens']:.0f} | {h['tokens']['ratio_gm']:.2f} {fmt_ci(h['tokens']['ratio_gm_ci95'])} |")
    return lines


def write_tables(runs, head, fams, scaling, extra):
    lines = ["# Benchmark v4 results (generated by `bench/v4/charts.py`; do not edit)", ""]
    lines += ["## Held-out suite, per model and latency", "",
              "Differences are Weave minus native: mean over tasks of per-task means, 95% cluster bootstrap over tasks. "
              "Ratio is the geometric mean of per-trial Weave/native.", ""]
    lines += headline_table(head)
    confirm = headline(runs, "confirm")
    if confirm:
        lines += ["", "## Confirm suite (fresh seeds, after the post-held-out fixes)", ""] + headline_table(confirm)
    confirm2 = headline(runs, "confirm2")
    if confirm2:
        lines += ["", "## Confirm2 suite (round 2: fresh seeds, footprints and echo; weave vs native)", ""] + headline_table(confirm2)
    real = headline_net(runs, "real")
    if real:
        lines += ["", "## Real services (`real` suite: SQLite, git, filesystem, local HTTP server, PyPI; no injected latency)", "",
                  "Wall time is net of provider waits (zero for OpenAI; pacing and retries for free tiers).", ""]
        lines += [x.replace(" 0 ms |", " real |") for x in headline_table(real)]
    confirm3 = headline(runs, "confirm3")
    if confirm3:
        lines += ["", "## Confirm3 suite (round 3: fresh seeds, Python sugar; weave vs native)", ""] + headline_table(confirm3)
    real2 = headline_net(runs, "real2")
    if real2:
        lines += ["", "## Real services, round 3 (`real2`: fresh seeds; no injected latency)", "",
                  "Wall time is net of provider waits (zero for OpenAI).", ""]
        lines += [x.replace(" 0 ms |", " real |") for x in headline_table(real2)]
    partial3 = headline_net(runs, "partial3")
    if partial3:
        lines += ["", "## Best-effort providers, round 3 (not pooled; wall net of pacing)", "",
                  "| model | suite | trials run | statuses |", "|---|---|---|---|"]
        lines += [f"| {h['label']} | {h['meta']['suite']} | {h['n']} | {', '.join(h['statuses'])} |" for h in partial3]
        lines += ["", "No (task, repeat) pair finished in both arms, so no paired comparison is reported."]
    partial = headline_net(runs, "partial2")
    if partial:
        lines += ["", "## Best-effort providers, round 2 (not pooled; wall net of pacing)", "",
                  "| model | suite | trials run | statuses |", "|---|---|---|---|"]
        lines += [f"| {h['label']} | {h['meta']['suite']} | {h['n']} | {', '.join(h['statuses'])} |" for h in partial]
        lines += [""] + headline_table(partial)
    lines += family_table(fams, "## Held-out by family at 200 ms (mean per trial)")
    if confirm2:
        lines += family_table(families(runs, 200.0, "confirm2"), "## Confirm2 by family at 200 ms (mean per trial)")
    if real:
        lines += family_table(families(runs, 0.0, "real"), "## Real services by family (mean per trial)")
    if confirm3:
        lines += family_table(families(runs, 200.0, "confirm3"), "## Confirm3 by family at 200 ms (mean per trial)")
    if real2:
        lines += family_table(families(runs, 0.0, "real2"), "## Real services, round 3 (`real2`), by family (mean per trial)")
    if scaling:
        lines += ["", "## Scaling suite (mean per trial)", "",
                  "| model | latency | task | pass W / N | turns W / N | wall s W / N | tokens W / N |", "|---|---|---|---|---|---|---|"]
        for (label, lat, task), v in sorted(scaling.items(), key=lambda kv: (kv[0][0], -kv[0][1], kv[0][2].split('-')[0], int(kv[0][2].split('-')[1][1:]))):
            w, n = v.get("weave"), v.get("native")
            if w and n:
                lines.append(f"| {label} | {lat:.0f} ms | {task} | {w['passed']}/{w['n']} / {n['passed']}/{n['n']} | "
                             f"{w['turns']:.2f} / {n['turns']:.2f} | {w['wall']:.2f} / {n['wall']:.2f} | {w['tokens']:.0f} / {n['tokens']:.0f} |")
        lines += ["", "Least-squares slopes over the scaling suite (per-trial means):", "",
                  "| model | latency | fan-out tokens per item W / N | chain turns per hop W / N |", "|---|---|---|---|"]
        for label, lat in sorted({(k[0], k[1]) for k in scaling}, key=lambda x: (x[0], -x[1])):
            def slope(fam, mode, key):
                pts = [(v[mode]["size"], v[mode][key]) for (lab, la, t), v in scaling.items()
                       if lab == label and la == lat and mode in v and v[mode]["family"] == fam]
                if len(pts) < 2:
                    return float("nan")
                mx, my = statistics.fmean(p[0] for p in pts), statistics.fmean(p[1] for p in pts)
                return sum((x - mx) * (y - my) for x, y in pts) / sum((x - mx) ** 2 for x, _ in pts)
            lines.append(f"| {label} | {lat:.0f} ms | {slope('fanout_sum', 'weave', 'tokens'):.1f} / {slope('fanout_sum', 'native', 'tokens'):.1f} | "
                         f"{slope('chain', 'weave', 'turns'):.2f} / {slope('chain', 'native', 'turns'):.2f} |")
    lines += extra
    lines += ["", "## Runs", "", "| label | suite | run directory | source commit | trials | total tokens |", "|---|---|---|---|---|---|"]
    for suite, entries in runs.items():
        for label, run in entries.items():
            meta, rows = load(run)
            lines.append(f"| {label} | {suite} | `{run}` | `{meta['source_commit'][:7]}` | {len(rows)} | {sum(r['total_tokens'] for r in rows):,} |")
    TABLES.write_text("\n".join(lines) + "\n")


def scaling_data(runs):
    out = {}
    for label, run in runs.get("scaling", {}).items():
        _, rows = load(run)
        for r in rows:
            out.setdefault((label, r["latency_ms"], r["task"]), {}).setdefault(r["mode"], []).append(r)
    agg = {}
    for key, modes in out.items():
        agg[key] = {m: {"n": len(g), "passed": sum(r["passed"] for r in g), "size": g[0]["size"], "family": g[0]["family"],
                        "turns": statistics.fmean(r["turns"] for r in g), "wall": statistics.fmean(r["wall_s"] for r in g),
                        "tokens": statistics.fmean(r["total_tokens"] for r in g)} for m, g in modes.items()}
    return agg


def ablation(runs):
    lines = []
    for label, run in runs.get("ablation", {}).items():
        _, rows = load(run)
        lines += ["", f"## Ablation: loop pipelining off ({label}, 200 ms)", "",
                  "| family | pass pipelined / off | exec s pipelined / off | wall s pipelined / off |", "|---|---|---|---|"]
        for fam in sorted({r["family"] for r in rows}):
            a, b = sel(rows, family=fam, mode="weave"), sel(rows, family=fam, mode="weave_nopipe")
            if a and b:
                m = lambda g, k: statistics.fmean(r[k] for r in g)
                lines.append(f"| {fam} | {sum(r['passed'] for r in a)}/{len(a)} / {sum(r['passed'] for r in b)}/{len(b)} | "
                             f"{m(a, 'exec_s'):.2f} / {m(b, 'exec_s'):.2f} | {m(a, 'wall_s'):.2f} / {m(b, 'wall_s'):.2f} |")
    return lines


def charts_v5(runs, fp):
    import matplotlib.pyplot as plt
    if fp:
        labels = list(fp)
        modes = (("weave", "Weave", BLUE), ("weave_nofp", "Weave, no footprints", "#9db5ee"), ("native", "native", GREY))
        fig, ax = plt.subplots(figsize=(7.2, 2.8))
        width = 0.26
        for k, (mode, name, color) in enumerate(modes):
            ys = [fp[l]["exec"].get(mode, 0) for l in labels]
            xs = [j + (k - 1) * width for j in range(len(labels))]
            ax.bar(xs, ys, width * 0.92, color=color, label=name)
            for x, y in zip(xs, ys):
                ax.text(x, y + 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=7)
        ax.set_xticks(range(len(labels)), labels)
        ax.set_ylabel("tool/script execution s per trial")
        ax.set_title("confirm2, write-loop families (triage, notify_gold), 200 ms per call", fontsize=9)
        ax.legend(frameon=False, fontsize=7, ncol=3, loc="upper center", bbox_to_anchor=(0.5, -0.1))
        fig.tight_layout()
        save(fig, "benchmark-v5-footprints")
    real = [h for h in headline(runs, "real")]
    if real:
        metrics = (("turns", "model turns"), ("wall", "wall time"), ("tokens", "total tokens"))
        fig, ax = plt.subplots(figsize=(7.2, 2.9))
        width = 0.8 / max(1, len(real))
        for i, h in enumerate(real):
            xs = [j + (i - (len(real) - 1) / 2) * width for j in range(len(metrics))]
            ys = [h[m]["ratio_gm"] for m, _ in metrics]
            lo = [y - h[m]["ratio_gm_ci95"][0] for y, (m, _) in zip(ys, metrics)]
            hi = [h[m]["ratio_gm_ci95"][1] - y for y, (m, _) in zip(ys, metrics)]
            ax.bar(xs, ys, width * 0.9, yerr=[lo, hi], capsize=2, label=h["label"],
                   color=plt.cm.Greens(0.45 + 0.5 * i / max(1, len(real) - 1)))
            for x, y in zip(xs, ys):
                ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=7, color="white")
        ax.axhline(1.0, color="#333", lw=0.8, ls="--")
        ax.set_xticks(range(len(metrics)), [m for _, m in metrics])
        ax.set_ylabel("Weave / native (geo. mean)")
        ax.set_title("Real services (SQLite, git, files, HTTP, PyPI): below 1 means Weave used less", fontsize=9)
        ax.legend(frameon=False, fontsize=7, ncol=len(real), loc="upper center", bbox_to_anchor=(0.5, -0.12))
        fig.tight_layout()
        save(fig, "benchmark-v5-real")


def charts_v6(runs):
    """Round 2 (`real`) vs round 3 (`real2`): Weave/native wall time and turns per OpenAI model."""
    import matplotlib.pyplot as plt
    before = {h["label"]: h for h in headline(runs, "real")}
    after = {h["label"]: h for h in headline(runs, "real2")}
    labels = [l for l in after if l in before]
    if not labels:
        return
    fig, axes = plt.subplots(1, 2, figsize=(7.2, 2.9), sharey=True)
    for ax, (metric, title) in zip(axes, (("wall", "wall time"), ("turns", "model turns"))):
        for k, (data, name, color) in enumerate(((before, "round 2 (`real`)", GREY), (after, "round 3 (`real2`)", BLUE))):
            xs = [j + (k - 0.5) * 0.38 for j in range(len(labels))]
            ys = [data[l][metric]["ratio_gm"] for l in labels]
            lo = [y - data[l][metric]["ratio_gm_ci95"][0] for y, l in zip(ys, labels)]
            hi = [data[l][metric]["ratio_gm_ci95"][1] - y for y, l in zip(ys, labels)]
            ax.bar(xs, ys, 0.36, yerr=[lo, hi], capsize=2, color=color, label=name)
            for x, y in zip(xs, ys):
                ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=7, color="white")
        ax.axhline(1.0, color="#333", lw=0.8, ls="--")
        ax.set_xticks(range(len(labels)), labels, fontsize=7)
        ax.set_title(f"Weave / native {title}", fontsize=9)
    axes[0].set_ylabel("geo. mean ratio (below 1: Weave less)")
    axes[0].legend(frameon=False, fontsize=7, loc="upper left")
    fig.suptitle("Real services before and after Python sugar (fresh seeds in round 3)", fontsize=9)
    fig.tight_layout()
    save(fig, "benchmark-v6-real")


def charts_v7(runs):
    """Weave/native wall time and turns on real services across rounds 2, 3 and 4 (GPT-4.1, GPT-5.4 mini)."""
    import matplotlib.pyplot as plt
    rounds = [(suite, name, color) for suite, name, color in (
        ("real", "round 2 (`real`)", "#c9ced6"), ("real2", "round 3 (`real2`)", GREY), ("confirm4", "round 4 (`confirm4`)", BLUE))
        if suite in runs]
    if not any(s == "confirm4" for s, _, _ in rounds):
        return
    data = {s: {h["label"]: h for h in headline(runs, s)} for s, _, _ in rounds}
    labels = [l for l in data["confirm4"] if all(l in data[s] for s, _, _ in rounds)]
    fig, axes = plt.subplots(1, 2, figsize=(7.2, 2.9), sharey=True)
    width = 0.8 / len(rounds)
    for ax, (metric, title) in zip(axes, (("wall", "wall time"), ("turns", "model turns"))):
        for k, (suite, name, color) in enumerate(rounds):
            xs = [j + (k - (len(rounds) - 1) / 2) * width for j in range(len(labels))]
            ys = [data[suite][l][metric]["ratio_gm"] for l in labels]
            lo = [y - data[suite][l][metric]["ratio_gm_ci95"][0] for y, l in zip(ys, labels)]
            hi = [data[suite][l][metric]["ratio_gm_ci95"][1] - y for y, l in zip(ys, labels)]
            ax.bar(xs, ys, width * 0.92, yerr=[lo, hi], capsize=2, color=color, label=name)
            for x, y in zip(xs, ys):
                ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=6.5, color="white" if color != "#c9ced6" else "#333")
        ax.axhline(1.0, color="#333", lw=0.8, ls="--")
        ax.set_xticks(range(len(labels)), labels, fontsize=7)
        ax.set_title(f"Weave / native {title}", fontsize=9)
    axes[0].set_ylabel("geo. mean ratio (below 1: Weave less)")
    axes[0].legend(frameon=False, fontsize=6.5, loc="upper left")
    fig.suptitle("Real services (SQLite, git, files, HTTP, PyPI), fresh seeds each round", fontsize=9)
    fig.tight_layout()
    save(fig, "benchmark-v7-real")


def charts_v8(runs):
    """tau-bench retail (external): Weave/native ratios with CIs, next to the confirm5 equal-settings comparison."""
    import matplotlib.pyplot as plt
    if "tau_retail" not in runs:
        return
    metrics = (("turns", "agent model calls"), ("wall", "wall time"), ("tokens", "total tokens"))
    fig, axes = plt.subplots(1, 2, figsize=(7.6, 3.0), sharey=True)
    panels = []
    for label, run in runs["tau_retail"].items():
        _, rows = tau_rows(run)
        panels.append((0, label, {m: stats.paired(rows, (lambda r: r["turns"]) if m == "turns" else (lambda r: r["wall_s"]) if m == "wall"
                                                   else (lambda r: r["total_tokens"]), i) for i, (m, _) in enumerate(metrics)}))
    for label, run in runs.get("confirm5", {}).items():
        _, rows = load(run)
        c = compare(rows, "weave_ptc", "native")
        panels.append((1, label, {"turns": c["turns"], "wall": c["wall"], "tokens": c["tokens"]}))
    for ax_i, title in ((0, "tau-bench retail (external, n = 7 per model)"), (1, "own real-services suite, both arms parallel on (n = 10)")):
        ax = axes[ax_i]
        group = [p for p in panels if p[0] == ax_i]
        width = 0.8 / max(1, len(group))
        for i, (_, label, d) in enumerate(group):
            xs = [j + (i - (len(group) - 1) / 2) * width for j in range(len(metrics))]
            ys = [d[m]["ratio_gm"] for m, _ in metrics]
            lo = [y - d[m]["ratio_gm_ci95"][0] for y, (m, _) in zip(ys, metrics)]
            hi = [d[m]["ratio_gm_ci95"][1] - y for y, (m, _) in zip(ys, metrics)]
            ax.bar(xs, ys, width * 0.9, yerr=[lo, hi], capsize=2, label=label, color=(GREY, BLUE)[i % 2])
            for x, y in zip(xs, ys):
                ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=6.5, color="white")
        ax.axhline(1.0, color="#333", lw=0.8, ls="--")
        ax.set_xticks(range(len(metrics)), [m for _, m in metrics], fontsize=7)
        ax.set_title(title, fontsize=8)
        ax.legend(frameon=False, fontsize=6.5, loc="upper left")
    axes[0].set_ylabel("Weave / native (geo. mean)")
    fig.suptitle("Round 5: an external benchmark (no gain, mixed) and an equal-settings check (gain holds)", fontsize=9)
    fig.tight_layout()
    save(fig, "benchmark-v8-tau")


def charts_v9(runs, key="tau_retail_r6", name="benchmark-v9-tau",
              title="Round 6, tau-bench retail (10 fresh test tasks per model; below 1 favours Weave)", cost=False):
    """tau-bench retail on fresh test tasks, per model and pooled, Weave/native ratios with 95% CIs."""
    import matplotlib.pyplot as plt
    if key not in runs:
        return
    metrics = (("turns", "agent model calls"), ("wall", "wall time"), ("tokens", "total tokens"))
    if cost:
        metrics += (("usd", "$ at list prices"),)
    groups = []
    for label, run in runs[key].items():
        _, rows = tau_rows(run)
        groups.append((label, rows))
    pooled = tau_pooled(runs, key)
    npairs = len({r["task"] for r in pooled if r["mode"] == "weave"} & {r["task"] for r in pooled if r["mode"] == "native"})
    groups.append((f"pooled ({npairs} pairs)", pooled))
    fig, ax = plt.subplots(figsize=(7.2, 3.1))
    width = 0.8 / len(groups)
    colors = (GREY, "#7d93c9", BLUE)
    for i, (label, rows) in enumerate(groups):
        d = {"turns": stats.paired(rows, lambda r: r["turns"], 0), "wall": stats.paired(rows, lambda r: r["wall_s"], 1),
             "tokens": stats.paired(rows, lambda r: r["total_tokens"], 2), "usd": stats.paired(rows, trial_usd, 3)}
        w, n = stats.describe(sel(rows, mode="weave")), stats.describe(sel(rows, mode="native"))
        xs = [j + (i - (len(groups) - 1) / 2) * width for j in range(len(metrics))]
        ys = [d[m]["ratio_gm"] for m, _ in metrics]
        lo = [y - d[m]["ratio_gm_ci95"][0] for y, (m, _) in zip(ys, metrics)]
        hi = [d[m]["ratio_gm_ci95"][1] - y for y, (m, _) in zip(ys, metrics)]
        ax.bar(xs, ys, width * 0.9, yerr=[lo, hi], capsize=2, color=colors[i % 3],
               label=f"{label}: pass {w['passed']}/{w['trials']} vs {n['passed']}/{n['trials']}")
        for x, y in zip(xs, ys):
            ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=6.5, color="white")
    ax.axhline(1.0, color="#333", lw=0.8, ls="--")
    ax.set_xticks(range(len(metrics)), [m for _, m in metrics], fontsize=8)
    ax.set_ylabel("Weave / native (geo. mean)")
    ax.legend(frameon=False, fontsize=6.5, loc="upper left")
    ax.set_title(title, fontsize=8.5)
    fig.tight_layout()
    save(fig, name)


def _configure_plots():
    import matplotlib
    matplotlib.use("Agg")
    logging.getLogger("matplotlib.font_manager").setLevel(logging.ERROR)
    matplotlib.rcParams.update({"font.size": 9, "axes.spines.top": False, "axes.spines.right": False, "svg.hashsalt": "weave"})


def charts(head, fams, scaling):
    _configure_plots()
    import matplotlib.pyplot as plt

    # Figure 1: Weave/native ratios with CIs, per model, at 200 ms.
    rows = [h for h in head if h["latency"] == 200.0]
    metrics = (("turns", "model turns"), ("wall", "wall time"), ("tokens", "total tokens"))
    fig, ax = plt.subplots(figsize=(7.2, 2.9))
    width = 0.8 / max(1, len(rows))
    for i, h in enumerate(rows):
        xs = [j + (i - (len(rows) - 1) / 2) * width for j in range(len(metrics))]
        ys = [h[m]["ratio_gm"] for m, _ in metrics]
        lo = [y - h[m]["ratio_gm_ci95"][0] for y, (m, _) in zip(ys, metrics)]
        hi = [h[m]["ratio_gm_ci95"][1] - y for y, (m, _) in zip(ys, metrics)]
        ax.bar(xs, ys, width * 0.9, yerr=[lo, hi], capsize=2, label=h["label"], color=plt.cm.Blues(0.45 + 0.5 * i / max(1, len(rows) - 1)))
        for x, y in zip(xs, ys):
            ax.text(x, 0.03, f"{y:.2f}", ha="center", va="bottom", fontsize=7, color="white")
    ax.axhline(1.0, color="#333", lw=0.8, ls="--")
    ax.set_xticks(range(len(metrics)), [m for _, m in metrics])
    ax.set_ylabel("Weave / native (geo. mean)")
    ax.set_title("Held-out suite, 200 ms per backend call: below 1 means Weave used less", fontsize=9)
    ax.legend(frameon=False, fontsize=7, ncol=len(rows), loc="upper center", bbox_to_anchor=(0.5, -0.12))
    fig.tight_layout()
    save(fig, "benchmark-v4")

    # Figure 2: per-family wall time at 200 ms for each model.
    labels = sorted({k[0] for k in fams}, key=[h["label"] for h in rows].index)
    fam_names = sorted({k[1] for k in fams})
    fig, axes = plt.subplots(1, len(labels), figsize=(2.6 * len(labels), 2.9), sharey=True, squeeze=False)
    for ax, label in zip(axes[0], labels):
        for k, (mode, color) in enumerate((("weave", BLUE), ("native", GREY))):
            ys = [fams.get((label, f, mode), {}).get("wall", 0) for f in fam_names]
            ax.barh([j + (k - 0.5) * 0.38 for j in range(len(fam_names))], ys, 0.36, color=color, label=mode)
        ax.set_yticks(range(len(fam_names)), fam_names)
        ax.invert_yaxis()
        ax.set_xlabel("mean wall time (s)")
        ax.set_title(label, fontsize=8)
    axes[0][0].legend(frameon=False, fontsize=7, loc="lower right")
    fig.suptitle("Held-out suite by task family, 200 ms per backend call", fontsize=9)
    fig.tight_layout()
    save(fig, "benchmark-v4-families")

    # Figure 3: scaling.
    if scaling:
        fig, (a1, a2) = plt.subplots(1, 2, figsize=(7.2, 2.8))
        for mode, color in (("weave", BLUE), ("native", GREY)):
            for ax, fam, key, ylabel in ((a1, "fanout_sum", "tokens", "total tokens per trial"), (a2, "chain", "turns", "model turns per trial")):
                pts = sorted((v[mode]["size"], v[mode][key]) for (lab, lat, t), v in scaling.items()
                             if lat == 200.0 and mode in v and v[mode]["family"] == fam)
                if pts:
                    ax.plot([p[0] for p in pts], [p[1] for p in pts], "o-", color=color, label=mode)
                ax.set_ylabel(ylabel)
        a1.set_xlabel("fan-out width n (fanout_sum)")
        a2.set_xlabel("chain depth (chain)")
        a1.legend(frameon=False, fontsize=7)
        fig.tight_layout()
        save(fig, "benchmark-v4-scaling")


def trial_scatter_data(runs):
    """Keep complete held-out runs, including failed trials and both latency settings."""
    panels, skipped = [], []
    for label, directory in runs["held_out"].items():
        meta, rows = load(directory)
        source = f"v4/{directory}"
        if meta["kind"] != "live" or not rows:
            skipped.append((source, "no recorded trials"))
            continue
        rows = [r for r in rows if r["mode"] in ("weave", "native")]
        if not rows or any(type(r.get("backend_calls")) is not int or r["backend_calls"] < 0
                           or type(r.get("total_tokens")) is not int or r["total_tokens"] <= 0
                           or r.get("unknown_usage_turns") for r in rows):
            skipped.append((source, "missing calls or incomplete token counts"))
            continue
        pairs = {}
        for row in rows:
            key = (row["task"], row["repeat"], row["latency_ms"])
            pair = pairs.setdefault(key, {})
            if row["mode"] in pair:
                raise ValueError(f"duplicate trial in {source} for {key}")
            pair[row["mode"]] = row
        same = [(p["weave"], p["native"]) for p in pairs.values()
                if len(p) == 2 and p["weave"]["passed"] and p["native"]["passed"]
                and p["weave"]["backend_calls"] == p["native"]["backend_calls"]]
        panels.append(dict(label=label, source=source, rows=rows, matched=len(same),
                           lower=sum(w["total_tokens"] < n["total_tokens"] for w, n in same)))
    return panels, skipped


def trial_scatter(runs):
    """Plot recorded trials at their actual coordinates, without jitter or imputation."""
    import matplotlib.pyplot as plt
    from matplotlib.lines import Line2D
    from matplotlib.ticker import FuncFormatter, MultipleLocator

    panels, skipped = trial_scatter_data(runs)
    n = max(1, len(panels))
    fig, axes = plt.subplots(1, n, figsize=(11, 5.9), sharex=True, sharey=True, squeeze=False)
    fig.subplots_adjust(left=.078, right=.974, top=.72, bottom=.305, wspace=.12)
    ink, muted = "#15293e", "#485d70"
    modes = [("weave", "Weave", "#1756c3", "o"), ("native", "Native", "#c55814", "^")]
    total = sum(len(p["rows"]) for p in panels)
    failures = sum(not row["passed"] for p in panels for row in p["rows"])
    fig.text(.046, .925, "Total tokens by backend call count", weight="bold", size=17, color=ink)
    fig.text(.046, .869, f"Held-out suite   /   {total} trials   /   {failures} failed   /   Overlapping marks share coordinates",
             size=10, color=muted)
    legend = [Line2D([], [], marker=m, ls="", color=c, label=label) for _, label, c, m in modes]
    legend.append(Line2D([], [], marker="x", ls="", color=ink, label="Failed trial"))
    fig.legend(handles=legend, loc="upper right", bbox_to_anchor=(.98, .97), frameon=False,
               ncol=3, handletextpad=.2, columnspacing=1, fontsize=9)
    if not panels:
        axes[0, 0].set_axis_off()
        axes[0, 0].text(.5, .5, "No complete runs", ha="center", color=muted)
    for ax, panel in zip(axes[0], panels):
        ax.set_title(panel["label"], loc="left", fontweight="bold", pad=12, color=ink, size=11)
        ax.set_yscale("log", base=2)
        ax.set_yticks([2000 * 2**i for i in range(6)])
        ax.yaxis.set_major_formatter(FuncFormatter(lambda x, _: f"{x:,.0f}"))
        ax.xaxis.set_major_locator(MultipleLocator(10))
        ax.set_axisbelow(True)
        ax.grid(axis="y", color="#dce4ec", lw=.7)
        ax.spines[:].set_visible(False)
        ax.tick_params(axis="both", length=0, colors=muted, pad=5, labelsize=8)
        for mode, _, color, marker in modes:
            for passed in (True, False):
                rows = sel(panel["rows"], mode=mode, passed=passed)
                ax.scatter([r["backend_calls"] for r in rows], [r["total_tokens"] for r in rows],
                           marker=marker if passed else "x", color=color,
                           s=24 if passed else 34, alpha=.48 if passed else .94,
                           linewidths=0 if passed else 1.35, zorder=2 if passed else 3)
        ax.margins(x=.08, y=.09)
        ax.set_xlim(left=0)
    if panels:
        axes[0, 0].set_ylabel("Total tokens  (log scale)", color=ink, labelpad=9)
        fig.text(.52, .225, "Backend calls per trial", ha="center", size=10, color=ink)
        matched, lower = (sum(p[k] for p in panels) for k in ("matched", "lower"))
        if matched:
            fig.text(.046, .159, f"Among {matched} pairs where both passed with the same call count, "
                     f"Weave used fewer tokens in {lower}.", size=10, color=ink, weight="bold")
    sources = [p["source"] for p in panels] + [f"{src}  (skipped, {why})" for src, why in skipped]
    fig.text(.046, .105, "Recorded runs under bench/results", size=8, color=muted)
    for i, name in enumerate(sources):
        fig.text(.28, .106 - .032 * i, name, family="monospace", size=7.6, color=muted)
    save(fig, "benchmark-v4-tokens-vs-calls")
    plt.close(fig)
    # Matplotlib emits trailing spaces inside multi-line SVG paths.
    svg = ASSETS / "benchmark-v4-tokens-vs-calls.svg"
    svg.write_text(svg.read_text(encoding="utf-8").replace(" \n", "\n"), encoding="utf-8")


def save(fig, name):
    for ext in ("svg", "png"):
        fig.savefig(ASSETS / f"{name}.{ext}", dpi=180, metadata={"Date": None} if ext == "svg" else None)


def main():
    runs = json.loads((RESULTS / "runs.json").read_text())
    if sys.argv[1:] == ["--tokens-vs-calls"]:
        _configure_plots()
        trial_scatter(runs)
        return
    head = headline(runs)
    fams = families(runs)
    scaling = scaling_data(runs)
    fp_lines, fp = footprint_section(runs)
    extra = ablation(runs) + fp_lines + (echo_section(runs) if fp else [])
    if "confirm3" in runs or "real2" in runs:
        extra += static_section(runs)
    extra += round4_section(runs)
    r6 = tau_section(runs, "tau_retail_r6",
                     "## tau-bench retail, round 6 (`retail_test10r6`: 10 fresh test-split tasks, 1 repeat; Addendum 6)",
                     "Both arms send `parallel_tool_calls: true` (OpenAI's default, as in tau-bench's own runs). The Weave arm uses "
                     "`conversational=True`, `persist_variables=True` and sampled return shapes. Turns = agent model calls; tokens = "
                     "agent + user simulator. n = 10 pairs per model and 20 pooled: CIs are wide.")
    r7 = tau_section(runs, "tau_retail_r7",
                     "## tau-bench retail, round 7 (`retail_test12r7`: 12 fresh test-split tasks, 1 repeat; Addendum 7)",
                     "Both arms send `parallel_tool_calls: true`. The Weave arm is round 6's (`conversational=True`, "
                     "`persist_variables=True`, sampled return shapes), with the shapes now cached per environment. Turns = agent "
                     "model calls; tokens = agent + user simulator. n = 12 pairs per model and 24 pooled.")
    extra = r7 + r6 + tau_section(runs) + ptc_section(runs) + extra
    write_tables(runs, head, fams, scaling, extra)
    try:
        charts(head, fams, scaling)
        trial_scatter(runs)
        charts_v5(runs, fp)
        charts_v6(runs)
        charts_v7(runs)
        charts_v8(runs)
        charts_v9(runs)
        charts_v9(runs, "tau_retail_r7", "benchmark-v10-tau",
                  "Round 7, tau-bench retail (12 fresh test tasks per model; below 1 favours Weave)", cost=True)
    except ImportError:
        print("matplotlib not installed: wrote tables only")
    print(f"wrote {TABLES.relative_to(ROOT)} and assets/benchmark-v4*.svg")


if __name__ == "__main__":
    main()
