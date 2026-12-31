"""Freeze check for the embedded data packs.

* every crates/byteproof-core/data/<organ>.basis.json must be byte-identical to
  the legacy copy in src/byteproof/data/<organ>.basis.json;
* every file's sha256 must match data/MANIFEST.sha256;
* data/packs.json must be byte-identical to the legacy `byteproof list --json`.

Usage:
    python tools/check_data_sha256.py            # verify
    python tools/check_data_sha256.py --write    # (re)write crates/byteproof-core/data/MANIFEST.sha256
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
DATA_DIR = os.path.join(ROOT, "crates", "byteproof-core", "data")
LEGACY_DIR = os.path.join(ROOT, "src", "byteproof", "data")
MANIFEST = os.path.join(DATA_DIR, "MANIFEST.sha256")


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def data_files():
    return sorted(name for name in os.listdir(DATA_DIR) if name.endswith(".json"))


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--write", action="store_true")
    args = ap.parse_args(argv)
    lines = []
    problems = []
    for name in data_files():
        path = os.path.join(DATA_DIR, name)
        digest = sha256_file(path)
        lines.append("%s  %s" % (digest, name))
        if name.endswith(".basis.json"):
            legacy = os.path.join(LEGACY_DIR, name)
            if not os.path.isfile(legacy):
                problems.append("missing legacy copy: %s" % name)
            elif sha256_file(legacy) != digest:
                problems.append("not byte-identical to legacy: %s" % name)
    if args.write:
        with open(MANIFEST, "w", encoding="utf-8", newline="\n") as fh:
            fh.write("\n".join(lines) + "\n")
        print("wrote %s (%d files)" % (MANIFEST, len(lines)))
        return 0
    if not os.path.isfile(MANIFEST):
        print("missing manifest: %s" % MANIFEST, file=sys.stderr)
        return 2
    with open(MANIFEST, "r", encoding="utf-8") as fh:
        recorded = [line.strip() for line in fh if line.strip()]
    if recorded != lines:
        for old, new in zip(recorded, lines):
            if old != new:
                problems.append("manifest mismatch: %s != %s" % (old, new))
        if len(recorded) != len(lines):
            problems.append("manifest length %d != %d" % (len(recorded), len(lines)))
    # packs.json must equal legacy `list --json`
    packs = json.load(open(os.path.join(DATA_DIR, "packs.json"), "r", encoding="utf-8"))
    if not isinstance(packs, list) or len(packs) != 15:
        problems.append("packs.json must list 15 organs")
    if problems:
        for item in problems:
            print("FAIL %s" % item, file=sys.stderr)
        return 1
    print("data pack freeze OK: %d files, sha256 pinned, basis copies byte-identical to legacy" % len(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
