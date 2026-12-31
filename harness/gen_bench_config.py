"""Generate the three-caliber benchmark config (cold / inproc / pure).

Usage:
    python harness/gen_bench_config.py [--legacy-repos <dir>] [--out <path>]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
WORKSPACE = os.path.dirname(HERE)
LEGACY_REPOS = os.path.join(
    os.path.dirname(os.path.dirname(os.path.dirname(HERE))),
    "1ce43a91-\u516c\u5f00\u4ed3\u5e93\u76d8\u70b9\u4e0e-100-\u76ee\u6807\u5b9a\u4e49",
    "repos",
)

ORGANS = [
    "artifact-drift", "cert-ledger", "config-drift", "contract-drift", "depcheck-live",
    "http-semantics", "image-oracle", "media-trace", "media-type-check", "merge-fidelity",
    "mojibake-forensics", "sqltrace", "subset-audit", "testdeck", "version-audit",
]
EXE = ".exe" if os.name == "nt" else ""


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--legacy-repos", default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args(argv)
    legacy_repos = args.legacy_repos or LEGACY_REPOS

    cases = [
        {"id": "list --json", "args": ["list", "--json"], "cold_n": 10, "inproc_n": 40},
        {"id": "check contract-drift --json",
         "args": ["check", "contract-drift", "--input", "{samples}/contract-drift.minimal.json", "--json"],
         "cold_n": 10, "inproc_n": 40},
        {"id": "check mojibake-forensics --json",
         "args": ["check", "mojibake-forensics", "--input", "{samples}/mojibake-forensics.minimal.json", "--json"],
         "cold_n": 10, "inproc_n": 20},
        {"id": "check version-audit --json",
         "args": ["check", "version-audit", "--input", "{samples}/version-audit.minimal.json", "--json"],
         "cold_n": 10, "inproc_n": 30},
        {"id": "check contract-drift (text)",
         "args": ["check", "contract-drift", "--input", "{samples}/contract-drift.minimal.json"],
         "cold_n": 10, "inproc_n": 40},
    ]

    pure = [
        {"id": "mojibake-forensics evaluate (sample, 3 chars)", "adapter": "byteproof",
         "organ": "mojibake-forensics", "input": "{samples}/mojibake-forensics.minimal.json",
         "basis": "{workspace}/crates/byteproof-core/data/mojibake-forensics.basis.json", "n": 30},
    ]
    for name in ("mojibake-1kb.json", "mojibake-8kb.json", "mojibake-50kb.json"):
        path = os.path.join(WORKSPACE, "bench", "corpus", name)
        if os.path.isfile(path):
            pure.append({
                "id": "mojibake-forensics evaluate (generated %s)" % name,
                "adapter": "byteproof", "organ": "mojibake-forensics",
                "input": "{workspace}/bench/corpus/%s" % name,
                "basis": "{workspace}/crates/byteproof-core/data/mojibake-forensics.basis.json",
                "n": 10,
            })
    for slug in ORGANS:
        if slug == "mojibake-forensics":
            continue
        pure.append({
            "id": "%s evaluate (sample)" % slug, "adapter": "byteproof", "organ": slug,
            "input": "{samples}/%s.minimal.json" % slug,
            "basis": "{workspace}/crates/byteproof-core/data/%s.basis.json" % slug,
            "n": 1000,
        })

    cfg = {
        "product": "byteproof",
        "description": "byteproof benchmark: legacy Python vs Rust (cold / inproc / pure)",
        "workspace": os.path.relpath(WORKSPACE, os.path.join(HERE, "cases")).replace("\\", "/"),
        "legacy_repos": os.path.abspath(legacy_repos).replace("\\", "/"),
        "spawn_floor": "../reference/spawn_floors.json",
        "cold_n": 10,
        "inproc_n": 40,
        "impls": {
            "python": {
                "cwd": "{legacy_repos}/byteproof",
                "cmd": ["python", "-m", "byteproof.cli"],
                "env": {"PYTHONPATH": "{legacy_repos}/byteproof/src"},
                "tokens": {"samples": "{workspace}/samples", "workspace": "{workspace}"},
                "module": "byteproof.cli",
            },
            "rust": {
                "cwd": "{workspace}",
                "cmd": ["{workspace}/target/release/byteproof" + EXE],
                "env": {},
                "tokens": {"samples": "samples", "workspace": "{workspace}"},
                "inproc_exe": "{workspace}/target/release/examples/inproc_bench" + EXE,
            },
        },
        "cases": cases,
        "pure": pure,
    }
    out = args.out or os.path.join(HERE, "cases", "byteproof-bench.json")
    with open(out, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(cfg, fh, ensure_ascii=False, indent=2)
        fh.write("\n")
    print("wrote %s: %d cold/inproc cases, %d pure cases" % (out, len(cases), len(pure)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
