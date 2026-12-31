"""Per-organ differential check: legacy Python CLI vs Rust CLI, byte for byte.

Usage:
    python harness/check_organ.py <slug> [--bin <path>] [--legacy <dir>]
                                  [--cases <dir> ...] [--quiet]

For every subject .json in the case dirs (default: samples/<slug>.minimal.json
plus corpus/<slug>/*.json when present) it runs, on both sides:
    check <slug> --input <file> --json
    check <slug> --input <file>
    check <slug> --input - --json   (stdin)
and compares stdout bytes, stderr bytes and the exit code.

The legacy side is the read-only Python clone (default path below, or env
BYTEPROOF_LEGACY); the Rust side is target/release/byteproof.exe by default.

Exit code 0 = every case matches, 1 = at least one mismatch.
"""
from __future__ import annotations

import argparse
import json
import os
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


def run(cmd, cwd, env, stdin_bytes, timeout):
    try:
        proc = subprocess.run(cmd, cwd=cwd, env=env, input=stdin_bytes,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
        return proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired:
        return None, b"", b"<timeout>"


def first_diff(a, b):
    n = min(len(a), len(b))
    for i in range(n):
        if a[i] != b[i]:
            return i
    return n


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("slug")
    ap.add_argument("--bin", default=os.path.join(WORKSPACE, "target", "release", "byteproof.exe"))
    ap.add_argument("--legacy", default=DEFAULT_LEGACY)
    ap.add_argument("--cases", action="append")
    ap.add_argument("--modes", default="json,text,stdin")
    ap.add_argument("--no-basis", action="store_true", help="also run without --basis")
    ap.add_argument("--quiet", action="store_true")
    args = ap.parse_args(argv)

    slug = args.slug
    files = []
    for d in (args.cases or []):
        if os.path.isdir(d):
            files.extend(sorted(os.path.join(d, f) for f in os.listdir(d) if f.endswith(".json")))
        elif os.path.isfile(d):
            files.append(d)
    if not args.cases:
        default_cases = os.path.join(WORKSPACE, "corpus", slug)
        if os.path.isdir(default_cases):
            files.extend(sorted(os.path.join(default_cases, f) for f in os.listdir(default_cases) if f.endswith(".json")))
        sample = os.path.join(WORKSPACE, "samples", "%s.minimal.json" % slug)
        if os.path.isfile(sample):
            files.append(sample)
    if not files:
        print("no cases for %s" % slug, file=sys.stderr)
        return 2

    legacy_env = dict(os.environ)
    legacy_env["PYTHONPATH"] = os.path.join(args.legacy, "src")
    legacy_env["PYTHONIOENCODING"] = "utf-8"
    legacy_env["PYTHONDONTWRITEBYTECODE"] = "1"
    rust_env = dict(os.environ)

    modes = [m for m in args.modes.split(",") if m]
    total = 0
    failed = 0
    for path in files:
        base = os.path.basename(path)
        with open(path, "rb") as fh:
            raw = fh.read()
        variants = []
        if "json" in modes:
            variants.append(("json", ["--input", path, "--json"], None))
        if "text" in modes:
            variants.append(("text", ["--input", path], None))
        if "stdin" in modes:
            variants.append(("stdin", ["--input", "-", "--json"], raw))
        if args.no_basis:
            variants.append(("nobasis", ["--input", path, "--json", "--basis", os.path.join(WORKSPACE, "corpus", "_empty-basis.json")], None))
        for mode, tail, stdin_bytes in variants:
            total += 1
            py_cmd = [sys.executable, "-m", "byteproof.cli", "check", slug] + tail
            rs_cmd = [args.bin, "check", slug] + tail
            py = run(py_cmd, args.legacy, legacy_env, stdin_bytes, 120)
            rs = run(rs_cmd, WORKSPACE, rust_env, stdin_bytes, 120)
            ok = py == rs
            if not ok:
                failed += 1
            if not args.quiet or not ok:
                print("%-4s %-36s %-9s py_rc=%-4s rs_rc=%-4s" % (
                    "PASS" if ok else "FAIL", base, mode, py[0], rs[0]))
            if not ok:
                if py[0] != rs[0]:
                    print("     exit code: python %s vs rust %s" % (py[0], rs[0]))
                for name, a, b in (("stdout", py[1], rs[1]), ("stderr", py[2], rs[2])):
                    if a != b:
                        off = first_diff(a, b)
                        line = a[:off].count(b"\n") + 1
                        print("     %s differs at byte %d (line %d): python %d B vs rust %d B" % (
                            name, off, line, len(a), len(b)))
                        print("     py: %r" % a[max(0, off - 80):off + 120].decode("utf-8", "replace"))
                        print("     rs: %r" % b[max(0, off - 80):off + 120].decode("utf-8", "replace"))
    print("== %s: %d cases, %d pass, %d fail ==" % (slug, total, total - failed, failed))
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
