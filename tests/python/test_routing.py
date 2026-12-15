"""The selective router must decline weak or ambiguous matches."""

from __future__ import annotations

import math

import pytest
from weave.routing import bm25, recommend

CATALOG = {"lookup": "fetchOrder lookup id", "cancel": "cancel_order order id"}


def test_name_keyed_scores_cannot_be_silently_reordered():
    by_name = {"cancel": 0.1, "lookup": 0.8}
    assert recommend("fetch", CATALOG, by_name).suggestion == "lookup"
    with pytest.raises(ValueError, match="names"):
        recommend("fetch", CATALOG, {"other": 0.1, "lookup": 0.8})
    with pytest.raises(ValueError):
        recommend("fetch", CATALOG, [True, False])


def test_both_unique_winners_required():
    yes = recommend("fetch order", CATALOG, [0.62, 0.4])
    assert yes.suggestion == yes.semantic == yes.lexical == "lookup"
    assert yes.margin == pytest.approx(0.22)
    assert yes.agreement
    no = recommend("cancel order", CATALOG, [0.62, 0.4])
    assert no.lexical == "cancel" and no.semantic == "lookup"
    assert not no.agreement and no.suggestion is None


def test_weak_match_is_not_enough():
    small = recommend("fetch", CATALOG, [0.70, 0.69])
    assert small.agreement and small.suggestion is None
    assert (
        recommend("fetch", CATALOG, [0.70, 0.69], min_margin=0.005).suggestion
        == "lookup"
    )
    assert (
        recommend("fetch", CATALOG, [0.125, 0], min_margin=0.125).suggestion == "lookup"
    )


def test_decline_ties_even_when_margin_is_zero():
    assert recommend("fetch", CATALOG, [1, 1], min_margin=0).suggestion is None
    assert recommend("other", CATALOG, [1, 0]).suggestion is None
    assert recommend("", CATALOG, [1, 0]).suggestion is None
    assert recommend("fetch", {"a": "fetch", "b": "fetch"}, [1, 0]).suggestion is None


def test_unicode_and_stable_permutation():
    docs = {"café": "réserver une table", "train": "acheter un billet"}
    assert recommend("Réserver", docs, [0.4, 0.1]).suggestion == "café"
    assert (
        recommend("Réserver", dict(reversed(list(docs.items()))), [0.1, 0.4]).suggestion
        == "café"
    )
    assert bm25("a", ["", ""]) == [0, 0]
    assert bm25("a", []) == []


@pytest.mark.parametrize(
    "scores", [[math.nan, 0], [math.inf, 0], [-1.2, 0.1], [0], [1, 0, -1]]
)
def test_bad_cosines(scores):
    with pytest.raises(ValueError):
        recommend("abc", CATALOG, scores)


@pytest.mark.parametrize("value", [math.nan, math.inf, -0.001])
def test_bad_margin(value):
    with pytest.raises(ValueError):
        recommend("abc", CATALOG, [0, 0], min_margin=value)


def test_invalid_catalog():
    with pytest.raises(ValueError):
        recommend("fetch", {"a": "fetch"}, [0.5])
    with pytest.raises(ValueError):
        recommend("fetch", {" ": "fetch", "b": "lookup"}, [0.5, 0.4])
