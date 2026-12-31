"""Build a differential corpus for one organ from the legacy pytest suite.

Runs the legacy tests for <slug> (read-only clone) with a pytest plugin that
records every subject passed to the organ's evaluate(). The recorded subjects
are written to corpus/<slug>/<hash>.json; harness/check_organ.py then compares
the legacy CLI and the Rust CLI on each of them, byte for byte.

Usage:
    python harness/gen_corpus.py <slug> [--legacy <dir>] [--max N]
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
WORKSPACE = os.path.dirname(HERE)
def _default_legacy() -> str:
    env = os.environ.get("BYTEPROOF_LEGACY")
    if env:
        return env
    marker = os.path.join(HERE, "legacy_path.txt")
    if os.path.isfile(marker):
        with open(marker, "r", encoding="utf-8") as fh:
            return fh.read().strip()
    return os.path.join(
        os.path.dirname(os.path.dirname(os.path.dirname(HERE))),
        "1ce43a91-\u516c\u5f00\u4ed3\u5e93\u76d8\u70b9\u4e0e-100-\u76ee\u6807\u5b9a\u4e49",
        "repos",
        "byteproof",
    )


DEFAULT_LEGACY = _default_legacy()


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("slug")
    ap.add_argument("--legacy", default=DEFAULT_LEGACY)
    ap.add_argument("--max", type=int, default=0)
    args = ap.parse_args(argv)

    slug = args.slug
    out_dir = os.path.join(WORKSPACE, "corpus", slug)
    os.makedirs(out_dir, exist_ok=True)
    env = dict(os.environ)
    env["PYTHONPATH"] = os.pathsep.join([os.path.join(args.legacy, "src"), HERE])
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    env["BP_CORPUS_DIR"] = out_dir
    env["BP_CORPUS_SLUG"] = slug
    test_file = "tests/test_%s.py" % slug
    if not os.path.isfile(os.path.join(args.legacy, test_file)):
        print("no legacy test file %s" % test_file, file=sys.stderr)
        return 2
    cmd = [sys.executable, "-m", "pytest", test_file, "-q", "-p", "no:cacheprovider",
           "-p", "record_plugin", "--no-header", "--tb=no"]
    proc = subprocess.run(cmd, cwd=args.legacy, env=env)
    files = sorted(f for f in os.listdir(out_dir) if f.endswith(".json"))
    if args.max and len(files) > args.max:
        step = len(files) / float(args.max)
        keep = [files[int(i * step)] for i in range(args.max)]
        for name in files:
            if name not in keep:
                os.remove(os.path.join(out_dir, name))
        files = keep
    print("corpus %s: %d subjects (pytest rc=%s)" % (slug, len(files), proc.returncode))
    return 0


if __name__ == "__main__":
    sys.exit(main())
