"""Build an sdist with a lockfile for the crates actually shipped (Python 3.12+)."""

import argparse
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]


def unpack(archive, directory):
    with tarfile.open(archive) as package:
        package.extractall(directory, filter="data")
    root, = directory.iterdir()
    return root


def packages(root):
    with (root / "Cargo.lock").open("rb") as lock:
        rows = tomllib.load(lock)["package"]
    return {(p["name"], p["version"], p.get("source"), p.get("checksum")) for p in rows}


def build(out):
    # Maturin trims the workspace to the Python crates but copies the full
    # lockfile. Let Cargo prune it in a scratch tree, never in the checkout.
    subprocess.run(["cargo", "fetch", "--locked"], cwd=ROOT, check=True)
    env = dict(os.environ, CARGO_NET_OFFLINE="true")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)

        def archive(root, dest):
            subprocess.run(["maturin", "sdist", "--out", str(dest)],
                           cwd=root, env=env, check=True)
            result, = dest.glob("*.tar.gz")
            return result

        source = unpack(archive(ROOT, work / "original"), work / "source")
        metadata = ["cargo", "metadata", "--format-version", "1"]
        subprocess.run(metadata, cwd=source, env=env, stdout=subprocess.DEVNULL, check=True)
        result = archive(source, work / "release")
        final = unpack(result, work / "verify")
        if not packages(final) <= packages(ROOT):
            raise RuntimeError("sdist introduces dependencies outside the workspace lockfile")
        subprocess.run([*metadata, "--locked"], cwd=final, env=env,
                       stdout=subprocess.DEVNULL, check=True)
        out.mkdir(parents=True, exist_ok=True)
        (out / result.name).write_bytes(result.read_bytes())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=Path("dist"))
    build(parser.parse_args().out)
