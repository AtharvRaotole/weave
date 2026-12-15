"""Secondary, paired analysis of the one preselected target per agent run."""

import json
import random
import sys
from collections import defaultdict
from pathlib import Path


def analyze(rows):
    blocks = defaultdict(lambda: defaultdict(list))
    counts = defaultdict(
        lambda: {"direct": 0, "bounded": 0, "valid": 0, "n": 0, "wins": 0, "losses": 0}
    )
    for r in rows:
        a, b = r["llm_questions"]["live_match"], r["bounded"]["live_match"]
        blocks[r["domain"]][r["key"]].append(b - a)
        for group in (r["model"], r["domain"], "all"):
            c = counts[group]
            c["direct"] += a
            c["bounded"] += b
            c["valid"] += r["valid"]
            c["wins"] += b > a
            c["losses"] += a > b
            c["n"] += 1
    groups = [
        [sum(v) / len(v) for _, v in sorted(block.items())]
        for _, block in sorted(blocks.items())
    ]
    n = sum(map(len, groups))
    rng = random.Random(7209)
    samples = sorted(
        sum(rng.choice(g) for g in groups for _ in g) / n for _ in range(10000)
    )
    return {
        "counts": counts,
        "difference": sum(map(sum, groups)) / n,
        "ci95": [samples[250], samples[9749]],
    }


if __name__ == "__main__":
    print(
        json.dumps(
            analyze(list(map(json.loads, Path(sys.argv[1]).read_text().splitlines()))),
            indent=2,
        )
    )
