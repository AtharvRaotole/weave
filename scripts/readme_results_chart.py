#!/usr/bin/env python3
"""README Results chart: pass rates from prior preregistered comparisons.

Reads only committed result files and writes assets/readme-results.png
(opaque white background, so it stays legible in GitHub light and dark themes).

    python3 scripts/readme_results_chart.py

Requires Pillow and the DejaVu Sans fonts (fonts-dejavu-core on Debian/Ubuntu).
Every plotted count is recomputed from the committed rows and checked against
the figures documented in README.md and docs/benchmarks.md; the script exits
with an error if they disagree.
"""
import glob
import json
import os
import sys

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "assets", "readme-results.png")

FONT_DIRS = [
    "/usr/share/fonts/truetype/dejavu",
    "/usr/share/fonts/dejavu",
    "/Library/Fonts",
    "C:/Windows/Fonts",
]


def font(bold, size):
    name = "DejaVuSans-Bold.ttf" if bold else "DejaVuSans.ttf"
    for d in FONT_DIRS:
        p = os.path.join(d, name)
        if os.path.exists(p):
            return ImageFont.truetype(p, size)
    raise SystemExit(f"font {name} not found; install fonts-dejavu-core")


def rows(path):
    with open(os.path.join(ROOT, path)) as f:
        return [json.loads(line) for line in f if line.strip()]


def one(pattern):
    hits = sorted(glob.glob(os.path.join(ROOT, pattern)))
    if len(hits) != 1:
        raise SystemExit(f"expected one match for {pattern}, found {len(hits)}")
    return os.path.relpath(hits[0], ROOT)


def passed(rs, key, value):
    sel = [r for r in rs if r[key] == value]
    return sum(bool(r["passed"]) for r in sel), len(sel)


def collect():
    groups = []

    # Round 9 fan-out reconfirm on real services: weave_compact vs native, per model.
    fan = {"weave": [0, 0], "native": [0, 0]}
    per_model = []
    for d in sorted(glob.glob(os.path.join(ROOT, "bench/results/v12/*-confirm9-*"))):
        rs = rows(os.path.relpath(os.path.join(d, "rows.jsonl"), ROOT))
        w = passed(rs, "mode", "weave_compact")
        n = passed(rs, "mode", "native")
        model = "GPT-4.1" if "gpt-4.1" in rs[0]["model"] else "GPT-5.4 mini"
        per_model.append((model, w, n))
        for arm, (k, t) in (("weave", w), ("native", n)):
            fan[arm][0] += k
            fan[arm][1] += t
    groups.append({
        "label": ["Fan-out over real services", "Round 9, two models"],
        "weave": tuple(fan["weave"]), "native": tuple(fan["native"]),
        "expect": ((40, 40), (27, 40)),
        "note": "; ".join(f"{m}: {w[0]}/{w[1]} vs {n[0]}/{n[1]}" for m, w, n in per_model),
    })

    # Round 9 BFCL v4 multi_turn_base, per model.
    for model_key, model in (("gpt-4.1", "GPT-4.1"), ("gpt-5.4-mini", "GPT-5.4 mini")):
        rs = rows(one(f"bench/results/v12/*-evidence-{model_key}-*-W3/rows.jsonl"))
        expect = {"GPT-4.1": ((38, 60), (35, 60)), "GPT-5.4 mini": ((18, 60), (27, 60))}[model]
        groups.append({
            "label": ["BFCL v4 multi-turn", f"Round 9, {model}"],
            "weave": passed(rs, "arm", "weave"), "native": passed(rs, "arm", "native"),
            "expect": expect,
        })

    # Round 15 primary lc100r15: committed analysis report (repeat 0 = A + A2, repeat 1 = C).
    with open(os.path.join(ROOT, "bench/results/v15/analysis/report.json")) as f:
        r15 = json.load(f)["lc100r15"]
    rep0 = rows("bench/results/v15/analysis/lc100-rep0/rows.jsonl")
    rep1 = rows(one("bench/results/v15/*-r15C/rows.jsonl"))
    raw15 = tuple(
        (passed(rep0, "arm", arm)[0] + passed(rep1, "arm", arm)[0], len(rep0) // 2 + len(rep1) // 2)
        for arm in ("weave", "native")
    )
    reported15 = ((int(r15["pass"]["weave_total"]), r15["trial_pairs"]),
                  (int(r15["pass"]["native_total"]), r15["trial_pairs"]))
    if raw15 != reported15:
        raise SystemExit(f"round 15 rows {raw15} disagree with analysis report {reported15}")
    groups.append({
        "label": ["BFCL held-out long context", "Round 15, GPT-5.4 mini"],
        "weave": reported15[0], "native": reported15[1],
        "expect": ((103, 200), (83, 200)),
    })

    # Round 16 primary: all fresh pairs, excluding the aborted invocation.
    # The repeat index is taken from the directory name. miss_func repeat 1 was
    # split into a run and a resume; id 131 weave was run twice and the analysis
    # keeps the resume row (docs/research/round16-results.md).
    merged = {}
    for d in sorted(glob.glob(os.path.join(ROOT, "bench/results/v16/2026*"))):
        if "ABORTED" in d:
            continue
        rep = 1 if "rep1" in os.path.basename(d) else 0
        for r in rows(os.path.relpath(os.path.join(d, "rows.jsonl"), ROOT)):
            key = (r["id"], r["arm"], rep)
            if key in merged and "resume" not in d:
                continue
            merged[key] = bool(r["passed"])
    w = sum(v for (i, arm, rep), v in merged.items() if arm == "weave")
    tw = sum(1 for key in merged if key[1] == "weave")
    n = sum(v for (i, arm, rep), v in merged.items() if arm == "native")
    tn = sum(1 for key in merged if key[1] == "native")
    with open(os.path.join(ROOT, "bench/results/v16/analysis/report.json")) as f:
        r16 = json.load(f)["primary_all_fresh"]
    reported16 = ((int(r16["pass"]["weave_total"]), r16["trial_pairs"]),
                  (int(r16["pass"]["native_total"]), r16["trial_pairs"]))
    if ((w, tw), (n, tn)) != reported16:
        raise SystemExit(f"round 16 rows {((w, tw), (n, tn))} disagree with analysis report {reported16}")
    groups.append({
        "label": ["BFCL fresh confirmation", "Round 16, GPT-5.4 mini"],
        "weave": (w, tw), "native": (n, tn),
        "expect": ((104, 326), (92, 326)),
        "annotation": "Did not confirm round 15",
    })

    for g in groups:
        if (g["weave"], g["native"]) != g["expect"]:
            raise SystemExit(f"{g['label']}: computed {(g['weave'], g['native'])} != documented {g['expect']}")
    return groups


# Palette: dark text on opaque white; colors chosen for contrast on white.
BG = "#ffffff"
INK = "#1f2328"
MUTED = "#57606a"
GRID = "#d8dee4"
AXIS = "#8c959f"
WEAVE = "#1f5f8b"
NATIVE = "#c3c9d1"
NATIVE_EDGE = "#6e7781"
WARN = "#9a3412"

S = 2  # render at 2x for sharp text


def draw(groups):
    W, H = 1200, 724
    img = Image.new("RGB", (W * S, H * S), BG)
    d = ImageDraw.Draw(img)

    def text(xy, s, f, fill=INK, anchor="la"):
        d.text((xy[0] * S, xy[1] * S), s, font=f, fill=fill, anchor=anchor)

    def rect(box, fill, outline=None, width=1):
        d.rectangle([c * S for c in box], fill=fill, outline=outline, width=width * S)

    def line(pts, fill, width=1):
        d.line([c * S for c in pts], fill=fill, width=width * S)

    f_title = font(True, 30 * S)
    f_sub = font(False, 19 * S)
    f_lab = font(True, 20 * S)
    f_lab2 = font(False, 17 * S)
    f_val = font(True, 18 * S)
    f_tick = font(False, 16 * S)
    f_leg = font(False, 18 * S)
    f_note = font(True, 17 * S)
    f_foot = font(False, 16 * S)

    text((40, 28), "Prior preregistered comparisons: tasks passed", f_title)
    text((40, 70), "Weave vs. native function calling, same models, tools and settings. Pass rate with counts.", f_sub, MUTED)

    # Legend
    lx = 40
    rect((lx, 106, lx + 22, 124), WEAVE)
    text((lx + 30, 115), "Weave", f_leg, anchor="lm")
    lx2 = lx + 120
    rect((lx2, 106, lx2 + 22, 124), NATIVE, NATIVE_EDGE)
    text((lx2 + 30, 115), "Native function calling", f_leg, anchor="lm")

    left, right = 346, 990
    top, row_h = 150, 92
    bottom = top + row_h * len(groups) - 14

    def x(pct):
        return left + (right - left) * pct / 100.0

    for pct in range(0, 101, 25):
        line((x(pct), top - 8, x(pct), bottom), GRID)
        text((x(pct), bottom + 10), f"{pct}%", f_tick, MUTED, anchor="ma")
    line((left, bottom, right, bottom), AXIS)

    for i, g in enumerate(groups):
        y0 = top + i * row_h
        text((left - 22, y0 + 22), g["label"][0], f_lab, anchor="rm")
        text((left - 22, y0 + 48), g["label"][1], f_lab2, MUTED, anchor="rm")
        for j, (arm, fill, edge) in enumerate((("weave", WEAVE, None), ("native", NATIVE, NATIVE_EDGE))):
            k, t = g[arm]
            pct = 100.0 * k / t
            by = y0 + 8 + j * 32
            if pct > 0:
                rect((left, by, x(pct), by + 26), fill, edge)
            text((x(pct) + 10, by + 13), f"{k}/{t} ({pct:.1f}%)", f_val, INK if arm == "weave" else MUTED, anchor="lm")
        if g.get("annotation"):
            text((right + 186, y0 + 40), g["annotation"], f_note, WARN, anchor="rm")

    foot_y = bottom + 44
    text((40, foot_y), "These are earlier runs, not measurements of the current checkout. Round 15 met its headline rule (+10.0 points);", f_foot, MUTED)
    text((40, foot_y + 24), "round 16 did not (+3.7 points, 95% CI -2.5 to +9.8). In round 9, GPT-5.4 mini passed fewer tasks with Weave (18/60 vs. 27/60).", f_foot, MUTED)
    text((40, foot_y + 48), "Sources: bench/results/v12, bench/results/v15, bench/results/v16. Chart script: scripts/readme_results_chart.py", f_foot, MUTED)

    img = img.resize((W, H), Image.LANCZOS)
    img.save(OUT, optimize=True)
    return OUT


def main():
    groups = collect()
    for g in groups:
        wk, wt = g["weave"]; nk, nt = g["native"]
        print(f"{' / '.join(g['label'])}: Weave {wk}/{wt} ({100*wk/wt:.1f}%), native {nk}/{nt} ({100*nk/nt:.1f}%)"
              + (f"  [{g['note']}]" if g.get("note") else ""))
    print("wrote", os.path.relpath(draw(groups), ROOT))


if __name__ == "__main__":
    sys.exit(main())
