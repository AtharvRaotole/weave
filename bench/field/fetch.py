"""Store only public wheel filenames for pinned releases. No packages are installed."""

import json
import sys
from pathlib import Path
from urllib.request import Request, urlopen

DEV = ["weave-lang/1.3.0", "uvloop/0.21.0", "cffi/1.17.1"]
TEST = [
    "numpy/2.2.3",
    "scipy/1.15.2",
    "pandas/2.2.3",
    "pyarrow/19.0.1",
    "duckdb/1.2.1",
    "pillow/11.1.0",
    "orjson/3.10.15",
    "pydantic-core/2.27.2",
    "grpcio/1.70.0",
    "aiohttp/3.11.18",
    "lxml/5.3.1",
    "msgspec/0.19.0",
    "rapidfuzz/3.12.1",
    "matplotlib/3.10.0",
    "markupsafe/3.0.2",
    "greenlet/3.1.1",
    "psutil/7.0.0",
    "multidict/6.1.0",
]


def main(root):
    for key in DEV + TEST:
        req = Request(
            "https://pypi.org/pypi/" + key + "/json",
            headers={
                "User-Agent": "Weave offline wheel coverage evaluation (github.com/AtharvRaotole/weave)"
            },
        )
        with urlopen(req, timeout=25) as stream:
            rows = json.load(stream)["urls"]
        names = sorted(
            r["filename"]
            for r in rows
            if r["packagetype"] == "bdist_wheel" and not r["yanked"]
        )
        assert names, key
        (root / (key.replace("/", "_") + ".json")).write_text(
            json.dumps(names, indent=1) + "\n"
        )
        print(key, len(names), flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
