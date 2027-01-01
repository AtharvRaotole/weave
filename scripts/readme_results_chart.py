#!/usr/bin/env python3
"""README Results chart: tasks passed, Weave vs. native function calling.

Reads only committed result files and writes assets/readme-results.png
(opaque white background, so it stays legible in GitHub light and dark themes).

    python3 scripts/readme_results_chart.py

Requires Pillow and the Inter font (fonts-inter on Debian/Ubuntu).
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


INTER = [
    "/usr/share/fonts/truetype/sand-box/google/Inter/Inter-VariableFont_opsz,wght.ttf",
    "/usr/share/fonts/truetype/inter/Inter-VariableFont_opsz,wght.ttf",
    "/usr/share/fonts/opentype/inter/Inter-VariableFont_opsz,wght.ttf",
]


def font(weight, size):
    for p in INTER:
        if os.path.exists(p):
            f = ImageFont.truetype(p, size)
            f.set_variation_by_axes([min(32, max(14, size / S)), weight])
            return f
    # Fallback: DejaVu Sans
    name = "DejaVuSans-Bold.ttf" if weight >= 600 else "DejaVuSans.ttf"
    for d in FONT_DIRS:
        p = os.path.join(d, name)
        if os.path.exists(p):
            return ImageFont.truetype(p, size)
    raise SystemExit("no Inter or DejaVu Sans font found")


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

    # weave-lang 1.5.2 live Azure runs. Older rounds stay in docs/benchmarks.md.
    fan = {"weave": [0, 0], "native": [0, 0]}
    per_model = []
    for d in sorted(glob.glob(os.path.join(ROOT, "bench/results/v152/confirm9/*"))):
        if not os.path.isfile(os.path.join(d, "rows.jsonl")):
            continue
        rs = rows(os.path.relpath(os.path.join(d, "rows.jsonl"), ROOT))
        w = passed(rs, "mode", "weave_compact")
        n = passed(rs, "mode", "native")
        model = "GPT-4.1" if "gpt-4.1" in rs[0]["model"] else "GPT-5.4 mini"
        per_model.append((model, w, n))
        for arm, (k, t) in (("weave", w), ("native", n)):
            fan[arm][0] += k
            fan[arm][1] += t
    groups.append({
        "label": "Fan-out, real services",
        "weave": tuple(fan["weave"]), "native": tuple(fan["native"]),
        "expect": ((39, 40), (30, 40)),
        "note": "; ".join(f"{m}: {w[0]}/{w[1]} vs {n[0]}/{n[1]}" for m, w, n in per_model),
    })

    rs = rows(one("bench/results/v152/r9-gpt41/*/rows.jsonl"))
    groups.append({
        "label": "BFCL, GPT-4.1",
        "weave": passed(rs, "arm", "weave"), "native": passed(rs, "arm", "native"),
        "expect": ((47, 60), (33, 60)),
    })

    rs = rows(one("bench/results/v152/r9-gpt54mini/*/rows.jsonl"))
    groups.append({
        "label": "BFCL, GPT-5.4 mini",
        "weave": passed(rs, "arm", "weave"), "native": passed(rs, "arm", "native"),
        "expect": ((37, 60), (24, 60)),
    })

    r15_rows = []
    for rep in (0, 1):
        r15_rows.extend(rows(one(f"bench/results/v152/r15/*-r15-rep{rep}/rows.jsonl")))
    groups.append({
        "label": "BFCL long context, round 15",
        "weave": passed(r15_rows, "arm", "weave"), "native": passed(r15_rows, "arm", "native"),
        "expect": ((117, 200), (89, 200)),
    })

    r16_rows = []
    for rep in (0, 1):
        for ab in ("lc", "mp", "mf"):
            r16_rows.extend(rows(one(f"bench/results/v152/r16/*-r16-{ab}-rep{rep}/rows.jsonl")))
    groups.append({
        "label": "BFCL confirmation, round 16",
        "weave": passed(r16_rows, "arm", "weave"), "native": passed(r16_rows, "arm", "native"),
        "expect": ((118, 326), (91, 326)),
    })

    for g in groups:
        if (g["weave"], g["native"]) != g["expect"]:
            raise SystemExit(f"{g['label']}: computed {(g['weave'], g['native'])} != documented {g['expect']}")
    return groups


# Restrained palette on an opaque white background.
BG = "#ffffff"
INK = "#1f2328"
LABEL = "#24292f"
MUTED = "#59636e"
GRID = "#eaeef2"
WEAVE = "#1f5f8b"
NATIVE = "#c9d1d9"

S = 2  # render at 2x for sharp text


def draw(groups):
    W = 1000
    left, right = 300, 880
    top, row_h = 76, 84
    bar_h, gap = 20, 6
    H = top + row_h * len(groups) + 34
    img = Image.new("RGB", (W * S, H * S), BG)
    d = ImageDraw.Draw(img)

    def text(xy, s, f, fill=INK, anchor="la"):
        d.text((xy[0] * S, xy[1] * S), s, font=f, fill=fill, anchor=anchor)

    def bar(x0, y0, x1, y1, fill):
        if x1 - x0 < 1:
            return
        r = min(3, (x1 - x0) / 2)
        d.rounded_rectangle([x0 * S, y0 * S, x1 * S, y1 * S], radius=r * S, fill=fill,
                            corners=(False, True, True, False))

    f_lab = font(500, 19 * S)
    f_val = font(600, 17 * S)
    f_val2 = font(500, 17 * S)
    f_tick = font(400, 14 * S)
    f_leg = font(400, 16 * S)

    # Legend
    lx = left
    d.rounded_rectangle([lx * S, 30 * S, (lx + 14) * S, 44 * S], radius=3 * S, fill=WEAVE)
    text((lx + 22, 37), "Weave", f_leg, LABEL, anchor="lm")
    lx2 = lx + 96
    d.rounded_rectangle([lx2 * S, 30 * S, (lx2 + 14) * S, 44 * S], radius=3 * S, fill=NATIVE)
    text((lx2 + 22, 37), "Native function calling", f_leg, LABEL, anchor="lm")

    bottom = top + row_h * len(groups) - (row_h - 2 * bar_h - gap) + 8

    def x(pct):
        return left + (right - left) * pct / 100.0

    for pct in (0, 25, 50, 75, 100):
        if pct:
            d.line([x(pct) * S, (top - 8) * S, x(pct) * S, bottom * S], fill=GRID, width=S)
        text((x(pct), bottom + 12), f"{pct}%", f_tick, MUTED, anchor="ma")

    for i, g in enumerate(groups):
        y0 = top + i * row_h
        text((left - 24, y0 + bar_h + gap / 2), g["label"], f_lab, LABEL, anchor="rm")
        for j, (arm, fill, fnt, col) in enumerate((("weave", WEAVE, f_val, INK), ("native", NATIVE, f_val2, MUTED))):
            k, t = g[arm]
            pct = 100.0 * k / t
            by = y0 + j * (bar_h + gap)
            bar(left, by, x(pct), by + bar_h, fill)
            text((x(pct) + 10, by + bar_h / 2), f"{k}/{t}", fnt, col, anchor="lm")
    d.line([left * S, (top - 8) * S, left * S, bottom * S], fill="#d0d7de", width=S)

    img = img.resize((W, H), Image.LANCZOS)
    img.save(OUT, optimize=True)
    return OUT


def main():
    groups = collect()
    for g in groups:
        wk, wt = g["weave"]; nk, nt = g["native"]
        print(f"{g['label']}: Weave {wk}/{wt}, native {nk}/{nt}")
    print("wrote", os.path.relpath(draw(groups), ROOT))


if __name__ == "__main__":
    sys.exit(main())
