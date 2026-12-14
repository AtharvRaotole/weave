"""Optional local tool shortlist. A recommendation is never execution permission."""

from __future__ import annotations

import math
import re
from collections import Counter
from collections.abc import Mapping, Sequence
from dataclasses import dataclass


@dataclass(frozen=True)
class Route:
    """None means the caller should use its normal full-catalog selector."""

    suggestion: str | None
    lexical: str
    semantic: str
    margin: float
    agreement: bool


def tokens(text: str) -> list[str]:
    """Split identifiers as well as ordinary text, preserving non-English words."""
    return re.findall(r"[^\W_]+", re.sub(r"([a-z])([A-Z])", r"\1 \2", text).casefold())


def bm25(query: str, descriptions: Sequence[str]) -> list[float]:
    """BM25, with each tool treated as one document in the current catalog."""
    documents = [Counter(tokens(doc)) for doc in descriptions]
    if not documents:
        return []
    n = len(documents)
    average = sum(sum(c.values()) for c in documents) / n or 1
    df = Counter(token for c in documents for token in c)
    terms = sorted(set(tokens(query)))
    weights = {t: math.log1p((n - df[t] + 0.5) / (df[t] + 0.5)) for t in terms}
    scores = []
    for doc in documents:
        norm = 1.2 * (0.25 + 0.75 * sum(doc.values()) / average)
        scores.append(sum(weights[t] * doc[t] * 2.2 / (doc[t] + norm) for t in terms))
    return scores


def recommend(
    query: str,
    catalog: Mapping[str, str],
    similarities: Mapping[str, float] | Sequence[float],
    *,
    min_margin: float = 0.02,
) -> Route:
    """Use an independent lexical match to check the host's semantic retrieval.

    The catalog maps unique names to textual tool descriptions. Supply cosine
    scores keyed by name, or in the catalog's insertion order. Users must still
    validate all arguments, policy and authorization, including any write.
    """
    if len(catalog) < 2 or len(catalog) != len(similarities):
        raise ValueError("provide one score per tool and at least two tools")
    if not isinstance(query, str) or not all(
        isinstance(d, str) for d in catalog.values()
    ):
        raise ValueError("expected a text query and text descriptions")
    if isinstance(min_margin, bool) or not math.isfinite(min_margin) or min_margin < 0:
        raise ValueError("invalid minimum margin")
    if isinstance(similarities, Mapping):
        if set(catalog) != set(similarities):
            raise ValueError("score names must match the catalog")
        similarities = [similarities[key] for key in catalog]
    if not all(
        not isinstance(score, bool) and math.isfinite(score) and abs(score) <= 1.00001
        for score in similarities
    ):
        raise ValueError("expected finite cosine scores")
    names = list(catalog)
    if not all(isinstance(key, str) and key.strip() for key in names):
        raise ValueError("expected named tools")
    scores = bm25(query, list(catalog.values()))
    a, b = sorted(range(len(names)), key=scores.__getitem__, reverse=True)[:2]
    c, d = sorted(range(len(names)), key=similarities.__getitem__, reverse=True)[:2]
    margin = similarities[c] - similarities[d]
    agree = a == c and scores[a] > scores[b] and margin > 0
    return Route(
        names[a] if agree and margin >= min_margin else None,
        names[a],
        names[c],
        margin,
        agree,
    )
