"""Offline records from actual wheel metadata and Sierra's simulated retail catalog."""

import hashlib
import itertools
import json
import random

from packaging.utils import parse_wheel_filename
from weave.clarify import Case, Question

from .fetch import DEV, TEST

SEEN = {
    "Coffee Maker",
    "Smart Thermostat",
    "Vacuum Cleaner",
    "Office Chair",
    "Digital Camera",
    "Luggage Set",
    "Water Bottle",
    "Desk Lamp",
}
DEV_PRODUCTS = {"T-Shirt", "Laptop", "Backpack"}
POLICIES = [("status", "status"), ("queue", "status"), ("status", "watch")]
TASKS = {
    "retail": [
        "I want a stock check. Record the availability either way. Don't save the item or set an alert.",
        "If the item is in stock, queue the exact SKU for my shortlist. If not, record its availability only.",
        "Create a restock watch for the exact SKU only if unavailable. Otherwise just record availability.",
    ],
    "pypi": [
        "Record whether the release includes an exact wheel for my build target. Only log the status either way.",
        "Queue the exact wheel for our offline cache if present. Otherwise only log its availability.",
        "If our exact build is missing, watch that target for a future build. If present, just record the status.",
    ],
}


def split(data, mode):
    products = json.loads((data / "products.json").read_text())
    prod = {x["name"]: x for x in products.values() if x["name"] not in SEEN}
    dev = mode == "dev"
    groups = {
        "retail": sorted(DEV_PRODUCTS if dev else prod.keys() - DEV_PRODUCTS),
        "pypi": DEV if dev else TEST,
    }
    rng = random.Random(7109 if dev else 7209)
    for domain, names in groups.items():
        order = list(names)
        rng.shuffle(order)
        for i, key in enumerate(order):
            choices = [key] + rng.sample([n for n in names if n != key], 2)
            rng.shuffle(choices)
            goal = i % 3
            prompt = f"{key}. {TASKS[domain][goal]} I can answer at most two questions."
            yield {
                "domain": domain,
                "key": key,
                "choices": choices,
                "goal": goal,
                "prompt": prompt,
            }


def wheel_data(path):
    # Exact tag audit only. Deliberately exclude abi3, universal2 and generic Python wheels.
    files = {}
    for name in json.loads(path.read_text()):
        for tag in parse_wheel_filename(name)[3]:
            py, abi, plat = tag.interpreter, tag.abi, tag.platform
            if not py.startswith("cp") or abi not in (py, py + "t"):
                continue
            os = next(
                (
                    family
                    for family in ("win", "macosx", "manylinux", "musllinux")
                    if plat.startswith(family)
                ),
                None,
            )
            arch = (
                "arm64"
                if plat.endswith(("_arm64", "_aarch64"))
                else "x86_64"
                if plat.endswith(("_x86_64", "_amd64"))
                else None
            )
            if os and arch:
                files.setdefault((abi, os, arch), name)
    abis = ["cp39", "cp310", "cp311", "cp312", "cp313", "cp313t", "cp314", "cp314t"]
    for key in itertools.product(
        abis, ("win", "macosx", "manylinux", "musllinux"), ("arm64", "x86_64")
    ):
        yield Case(
            {"available": key in files, "target": files.get(key, "/".join(key))},
            dict(zip(("abi", "platform", "cpu"), key)),
        )


def load(data, name):
    if "/" in name:
        return list(wheel_data(data / (name.replace("/", "_") + ".json")))
    products = json.loads((data / "products.json").read_text())
    prod = next(p for p in products.values() if p["name"] == name)
    return [
        Case({"available": row["available"], "target": row["item_id"]}, row["options"])
        for _, row in sorted(prod["variants"].items())
    ]


def keys_for(cases):
    return [Question(k, "Which " + k + "?") for k in sorted(cases[0].answers)]


def hidden_id(key, n):
    return (
        int.from_bytes(
            hashlib.sha256(("72-preview:" + key).encode()).digest()[:8], "big"
        )
        % n
    )
