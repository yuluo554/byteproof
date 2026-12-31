"""Create an isolated development kit (workspace copy) for a sub-task.

Usage:
    python harness/make_kit.py <dest-dir> [--corpus slug ...] [--legacy <dir>]

The kit is a full copy of the Rust workspace skeleton (crates + harness +
samples + selected corpus dirs + Cargo files) so that a developer/agent can
edit organ modules, build the CLI and run harness/check_organ.py without
touching the main workspace. Nothing in the kit is shared with the main
workspace: copy the finished organ files back explicitly.
"""
from __future__ import annotations

import argparse
import os
import shutil
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
WORKSPACE = os.path.dirname(HERE)
LEGACY = os.path.join(
    os.path.dirname(os.path.dirname(os.path.dirname(HERE))),
    "1ce43a91-\u516c\u5f00\u4ed3\u5e93\u76d8\u70b9\u4e0e-100-\u76ee\u6807\u5b9a\u4e49",
    "repos",
    "byteproof",
)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("dest")
    ap.add_argument("--corpus", action="append", default=[])
    ap.add_argument("--legacy", default=LEGACY)
    args = ap.parse_args(argv)
    dest = os.path.abspath(args.dest)
    os.makedirs(dest, exist_ok=True)
    for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
        src = os.path.join(WORKSPACE, name)
        if os.path.isfile(src):
            shutil.copy2(src, os.path.join(dest, name))
    for name in ("crates", "samples"):
        src = os.path.join(WORKSPACE, name)
        if os.path.isdir(src):
            shutil.copytree(src, os.path.join(dest, name), dirs_exist_ok=True)
    hdest = os.path.join(dest, "harness")
    os.makedirs(hdest, exist_ok=True)
    for name in os.listdir(HERE):
        if name.endswith(".py"):
            shutil.copy2(os.path.join(HERE, name), os.path.join(hdest, name))
    with open(os.path.join(hdest, "legacy_path.txt"), "w", encoding="utf-8") as fh:
        fh.write(args.legacy + "\n")
    for slug in args.corpus:
        src = os.path.join(WORKSPACE, "corpus", slug)
        if os.path.isdir(src):
            shutil.copytree(src, os.path.join(dest, "corpus", slug), dirs_exist_ok=True)
    print("kit ready: %s" % dest)
    return 0


if __name__ == "__main__":
    sys.exit(main())
