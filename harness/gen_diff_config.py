"""Generate harness/cases/byteproof-diff.json (the aggregate differential config).

Cases, all compared byte-for-byte on stdout + stderr + exit code:
  * list / list --json / --version
  * every organ: sample check (--json, text, stdin) + up to MAX_CORPUS corpus
    subjects (--json) + 1 corpus subject via text
  * error cases: missing file, bad JSON, non-object JSON, missing required field,
    unknown organ, unknown basis file, empty rule pack (exit 3), thin basis
  * R2 workflow: pack inspect -> pack accept -> receipt verify on a tiny wheel
    (each side writes into its own out dir under target/).

Usage: python harness/gen_diff_config.py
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
MAX_CORPUS = 40
BIN = "byteproof.exe" if os.name == "nt" else "byteproof"


def corpus_files(slug):
    d = os.path.join(WORKSPACE, "corpus", slug)
    if not os.path.isdir(d):
        return []
    return sorted(f for f in os.listdir(d) if f.endswith(".json"))


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--legacy-repos", help="override the legacy repos dir (e.g. in CI)")
    ap.add_argument("--out", help="output config path (default harness/cases/byteproof-diff.json)")
    args = ap.parse_args(argv)
    cases = [
        {"id": "list", "args": ["list"]},
        {"id": "list-json", "args": ["list", "--json"]},
        {"id": "version", "args": ["--version"]},
    ]
    for slug in ORGANS:
        sample = "samples/%s.minimal.json" % slug
        cases.append({"id": "sample-%s-json" % slug,
                      "args": ["check", slug, "--input", "{samples}/%s.minimal.json" % slug, "--json"]})
        cases.append({"id": "sample-%s-text" % slug,
                      "args": ["check", slug, "--input", "{samples}/%s.minimal.json" % slug]})
        cases.append({"id": "sample-%s-stdin" % slug,
                      "args": ["check", slug, "--input", "-", "--json"],
                      "stdin_file": "{samples}/%s.minimal.json" % slug})
        files = corpus_files(slug)
        if len(files) > MAX_CORPUS:
            step = len(files) / float(MAX_CORPUS)
            files = [files[int(i * step)] for i in range(MAX_CORPUS)]
        for name in files:
            cases.append({"id": "corpus-%s-%s" % (slug, name),
                          "args": ["check", slug, "--input", "{workspace}/corpus/%s/%s" % (slug, name), "--json"]})
        if files:
            cases.append({"id": "corpus-%s-%s-text" % (slug, files[0]),
                          "args": ["check", slug, "--input", "{workspace}/corpus/%s/%s" % (slug, files[0])]})
            cases.append({"id": "corpus-%s-%s-stdin" % (slug, files[0]),
                          "args": ["check", slug, "--input", "-", "--json"],
                          "stdin_file": "{workspace}/corpus/%s/%s" % (slug, files[0])})

    # error / contract cases
    cases += [
        {"id": "err-missing-file", "args": ["check", "contract-drift", "--input", "corpus/_errors/no-such-file.json", "--json"]},
        {"id": "err-bad-json", "args": ["check", "contract-drift", "--input", "{workspace}/corpus/_errors/bad.json", "--json"]},
        {"id": "err-non-object", "args": ["check", "contract-drift", "--input", "{workspace}/corpus/_errors/array.json", "--json"]},
        {"id": "err-missing-field", "args": ["check", "contract-drift", "--input", "{workspace}/corpus/_errors/empty-object.json", "--json"]},
        {"id": "err-unknown-organ", "args": ["check", "no-such-organ", "--input", "{samples}/contract-drift.minimal.json", "--json"]},
        {"id": "err-unknown-basis", "args": ["check", "contract-drift", "--input", "{samples}/contract-drift.minimal.json", "--basis", "corpus/_errors/no-such-basis.json", "--json"]},
        {"id": "err-empty-basis", "args": ["check", "contract-drift", "--input", "{samples}/contract-drift.minimal.json", "--basis", "{workspace}/corpus/_errors/empty-basis.json", "--json"]},
        {"id": "err-badsyntax-in-organ", "args": ["check", "config-drift", "--input", "{workspace}/corpus/_errors/bad.json", "--json"]},
        {"id": "pk-no-subcommand", "args": ["pack"]},
        {"id": "rc-no-subcommand", "args": ["receipt"]},
    ]

    # R2 workflow on the frozen r2-contract bundle
    r2 = os.path.join(WORKSPACE, "corpus", "r2")
    if os.path.isdir(r2):
        art = "{workspace}/corpus/r2/artifacts/demo-0.1.0-py3-none-any.whl"
        man = "{workspace}/corpus/r2/manifests/BP-R2-SIMPLE-001.manifest.json"
        prof = "{workspace}/corpus/r2/profiles/profile-simple.json"
        rec = "{out}/BP-R2-SIMPLE-001.receipt.json"
        cases += [
            {"id": "r2-pack-inspect-json", "args": ["pack", "inspect", "--artifact", art, "--delivery-id", "demo",
                                                    "--out", "{out}", "--source-label", "corpus/r2", "--json"]},
            {"id": "r2-pack-inspect-text", "args": ["pack", "inspect", "--artifact", art, "--delivery-id", "demo",
                                                    "--out", "{out}", "--source-label", "corpus/r2"]},
            {"id": "r2-pack-accept-json", "args": ["pack", "accept", "--artifact", art, "--manifest", man,
                                                   "--profile", prof, "--out", "{out}", "--json"]},
            {"id": "r2-pack-accept-text", "args": ["pack", "accept", "--artifact", art, "--manifest", man,
                                                   "--profile", prof, "--out", "{out}"]},
            {"id": "r2-receipt-verify-json", "args": ["receipt", "verify", "--artifact", art, "--manifest", man,
                                                      "--profile", prof, "--receipt", rec, "--out", "{out}", "--json"]},
            {"id": "r2-receipt-verify-text", "args": ["receipt", "verify", "--artifact", art, "--manifest", man,
                                                      "--profile", prof, "--receipt", rec, "--out", "{out}"]},
        ]

    legacy_repos = args.legacy_repos or LEGACY_REPOS
    cfg = {
        "product": "byteproof",
        "description": "byteproof differential cases: legacy Python CLI vs Rust CLI (byte for byte)",
        "workspace": os.path.relpath(WORKSPACE, os.path.join(HERE, "cases")).replace("\\", "/"),
        "legacy_repos": os.path.abspath(legacy_repos).replace("\\", "/"),
        "timeout_s": 120,
        "env": {"PYTHONIOENCODING": "utf-8"},
        "impls": {
            "python": {
                "cwd": "{legacy_repos}/byteproof",
                "cmd": ["python", "-m", "byteproof.cli"],
                "env": {"PYTHONPATH": "{legacy_repos}/byteproof/src"},
                "tokens": {"samples": "{legacy_repos}/byteproof/samples", "out": "{workspace}/target/r2-py"},
            },
            "rust": {
                "cwd": "{workspace}",
                "cmd": ["{workspace}/target/release/" + BIN],
                "env": {},
                "tokens": {"samples": "samples", "out": "{workspace}/target/r2-rs"},
            },
        },
        "cases": cases,
    }
    out = args.out or os.path.join(HERE, "cases", "byteproof-diff.json")
    with open(out, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(cfg, fh, ensure_ascii=False, indent=2)
        fh.write("\n")
    print("wrote %s: %d cases" % (out, len(cases)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
