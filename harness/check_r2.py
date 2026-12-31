"""R2 differential harness: legacy Python CLI vs Rust CLI, byte for byte.

Usage:
    $env:PYTHONIOENCODING="utf-8"; python harness/check_r2.py [--bin <path>] [--legacy <dir>]
                                                           [--only <name-substr>] [--keep]

For every case it runs the same command on both sides with isolated `--out`
directories and compares:

* exit code, stdout bytes, stderr bytes;
* every file written under the output directory (including `.staging/`),
  by relative path and byte content.

The R2 fixtures live in `corpus/r2/` (artifacts, profiles, manifests) and are
produced by `harness/make_r2_fixtures.py`. Scratch inputs that are *mutated*
(tampered receipts, tampered manifests, ...) are generated here from the
legacy CLI seeds, so both sides read the very same bytes.

Exit code 0 = every case matches, 1 = at least one mismatch.
"""
from __future__ import annotations

import argparse
import json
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


LEGACY = _default_legacy()
CORPUS = os.path.join(WORKSPACE, "corpus", "r2")
ART = os.path.join(CORPUS, "artifacts")
PROFILES = os.path.join(CORPUS, "profiles")
MANIFESTS = os.path.join(CORPUS, "manifests")
SCRATCH = os.path.join(HERE, "_r2_tmp")
INPUTS = os.path.join(SCRATCH, "inputs")

WHEEL1 = os.path.join(ART, "demo-0.1.0-py3-none-any.whl")
WHEEL2 = os.path.join(ART, "demo-0.2.0-py3-none-any.whl")
WHEEL3 = os.path.join(ART, "demo-0.3.0-py3-none-any.whl")
BUNDLE = os.path.join(ART, "bundle-0.1.0.zip")
BROKEN = os.path.join(ART, "broken-0.1.0.whl")


def legacy_env() -> dict:
    env = dict(os.environ)
    env["PYTHONPATH"] = os.path.join(LEGACY, "src")
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    return env


def run(cmd, cwd, env, timeout=120):
    try:
        proc = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
        return proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired:
        return None, b"", b"<timeout>"


def first_diff(a: bytes, b: bytes) -> int:
    n = min(len(a), len(b))
    for i in range(n):
        if a[i] != b[i]:
            return i
    return n


def snapshot(root: str) -> dict:
    files = {}
    for base, _dirs, names in os.walk(root):
        for name in names:
            full = os.path.join(base, name)
            rel = os.path.relpath(full, root).replace(os.sep, "/")
            with open(full, "rb") as fh:
                files[rel] = fh.read()
    return files


def write_text(path: str, text: str) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(text)


def load_json(path: str):
    with open(path, "r", encoding="utf-8") as fh:
        return json.load(fh)


def dump_json(path: str, payload) -> None:
    write_text(path, json.dumps(payload, ensure_ascii=False, indent=2) + "\n")


def seed_receipt(bin_path: str, artifact: str, manifest: str, profile: str, out_dir: str) -> str:
    os.makedirs(out_dir, exist_ok=True)
    cmd = [sys.executable, "-m", "byteproof.cli", "pack", "accept", "--artifact", artifact,
           "--manifest", manifest, "--profile", profile, "--out", out_dir]
    code, out, err = run(cmd, LEGACY, legacy_env())
    if code not in (0, 1):
        raise SystemExit("seed accept failed: %s %s" % (code, err.decode("utf-8", "replace")))
    names = [n for n in os.listdir(out_dir) if n.endswith(".receipt.json")]
    if len(names) != 1:
        raise SystemExit("seed accept produced no receipt: %r" % names)
    return os.path.join(out_dir, names[0])


def prepare_inputs(bin_path: str) -> None:
    shutil.rmtree(INPUTS, ignore_errors=True)
    os.makedirs(INPUTS, exist_ok=True)

    simple_seed = seed_receipt(
        bin_path, WHEEL1,
        os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json"),
        os.path.join(PROFILES, "profile-simple.json"),
        os.path.join(SCRATCH, "seed_simple"),
    )
    config_seed = seed_receipt(
        bin_path, WHEEL1,
        os.path.join(MANIFESTS, "BP-R2-CONFIG-001.manifest.json"),
        os.path.join(PROFILES, "profile-config.json"),
        os.path.join(SCRATCH, "seed_config"),
    )
    shutil.copyfile(simple_seed, os.path.join(INPUTS, "simple.receipt.json"))
    shutil.copyfile(config_seed, os.path.join(INPUTS, "config.receipt.json"))

    # tampered receipt: free-text summary changed (structure + counts remain legal)
    receipt = load_json(config_seed)
    receipt["result"]["summary"] = receipt["result"]["summary"] + "  [tampered]"
    dump_json(os.path.join(INPUTS, "tampered-summary.receipt.json"), receipt)

    # tampered receipt: one finding's evidence message changed (located at the finding axis)
    receipt = load_json(config_seed)
    for finding in receipt["findings"]:
        if finding["severity"] in ("warn", "info"):
            finding["evidence"]["message"] = str(finding["evidence"].get("message", "")) + " (edited)"
            break
    dump_json(os.path.join(INPUTS, "tampered-finding.receipt.json"), receipt)

    # structurally invalid receipt: result block removed -> contract breach
    receipt = load_json(simple_seed)
    del receipt["result"]
    dump_json(os.path.join(INPUTS, "broken-structure.receipt.json"), receipt)

    # counts inconsistent with findings -> contract breach
    receipt = load_json(simple_seed)
    receipt["result"]["info_count"] = receipt["result"]["info_count"] + 1
    dump_json(os.path.join(INPUTS, "broken-counts.receipt.json"), receipt)

    # profile with a changed reason -> profile file sha256 differs from the receipt
    profile = load_json(os.path.join(PROFILES, "profile-config.json"))
    profile["scope"]["required_entries"][0]["reason"] = "旧配置（已改）"
    dump_json(os.path.join(INPUTS, "profile-config-changed.json"), profile)

    # profile with a bad schema const -> contract breach on validate_profile
    profile = load_json(os.path.join(PROFILES, "profile-simple.json"))
    profile["schema"] = "byteproof.r2.profile/2"
    dump_json(os.path.join(INPUTS, "profile-bad-schema.json"), profile)

    # manifest with one entry sha256 edited (well-formed, but not this artifact)
    manifest = load_json(os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json"))
    for entry in manifest["entries"]:
        if entry["path"] == "demo/__init__.py":
            entry["sha256"] = "0" * 64
            break
    dump_json(os.path.join(INPUTS, "manifest-tampered.json"), manifest)

    # manifest whose derived_from.source is a host absolute path (contract breach)
    manifest = load_json(os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json"))
    manifest["derived_from"]["source"] = "/home/runner/work/demo"
    dump_json(os.path.join(INPUTS, "manifest-local-path.json"), manifest)

    # manifest with only a source label changed (semantics kept, digest broken)
    manifest = load_json(os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json"))
    manifest["derived_from"]["source"] = "fixture:demo-0.1.0-relabelled"
    dump_json(os.path.join(INPUTS, "manifest-relabelled.json"), manifest)

    # manifest with a container fact edited (claim does not match the reread)
    manifest = load_json(os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json"))
    manifest["format_facts"]["zip.entry_count"] = 999
    dump_json(os.path.join(INPUTS, "manifest-fact-tampered.json"), manifest)


MAN_SIMPLE = os.path.join(MANIFESTS, "BP-R2-SIMPLE-001.manifest.json")
MAN_CONFIG = os.path.join(MANIFESTS, "BP-R2-CONFIG-001.manifest.json")
MAN_CFGONLY = os.path.join(MANIFESTS, "BP-R2-CFGONLY-001.manifest.json")
MAN_MISS = os.path.join(MANIFESTS, "BP-R2-MISS-001.manifest.json")
MAN_BUDGET = os.path.join(MANIFESTS, "BP-R2-BUDGET-001.manifest.json")
MAN_ZIP = os.path.join(MANIFESTS, "BP-R2-ZIP-001.manifest.json")
MAN_BASE2 = os.path.join(MANIFESTS, "BP-R2-BASE-002.manifest.json")
MAN_BASE3 = os.path.join(MANIFESTS, "BP-R2-BASE-003.manifest.json")
MAN_UNK = os.path.join(MANIFESTS, "BP-R2-UNK-001.manifest.json")

PRO_SIMPLE = os.path.join(PROFILES, "profile-simple.json")
PRO_CONFIG = os.path.join(PROFILES, "profile-config.json")
PRO_CFGONLY = os.path.join(PROFILES, "profile-config-only.json")
PRO_MISS = os.path.join(PROFILES, "profile-missing.json")
PRO_BUDGET = os.path.join(PROFILES, "profile-budget.json")
PRO_ZIP = os.path.join(PROFILES, "profile-zip.json")
PRO_BASE2 = os.path.join(PROFILES, "profile-base2.json")
PRO_BASE3 = os.path.join(PROFILES, "profile-base3.json")
PRO_UNK = os.path.join(PROFILES, "profile-unknown-organ.json")

IN = lambda name: os.path.join(INPUTS, name)

CASES = [
    # ---- pack inspect -------------------------------------------------
    {"name": "inspect-wheel-json", "args": ["pack", "inspect", "--artifact", WHEEL1,
        "--delivery-id", "BP-R2-INSPECT-001", "--out", "{out}",
        "--source-label", "fixture:demo-0.1.0", "--build-command", "python -m build", "--json"]},
    {"name": "inspect-wheel-text", "args": ["pack", "inspect", "--artifact", WHEEL1,
        "--delivery-id", "BP-R2-INSPECT-001", "--out", "{out}"]},
    {"name": "inspect-zip-json", "args": ["pack", "inspect", "--artifact", BUNDLE,
        "--delivery-id", "BP-R2-INSPECT-002", "--out", "{out}", "--json"]},
    {"name": "inspect-zip-text", "args": ["pack", "inspect", "--artifact", BUNDLE,
        "--delivery-id", "BP-R2-INSPECT-002", "--out", "{out}"]},
    {"name": "inspect-tar-rc2", "args": ["pack", "inspect", "--artifact", os.path.join(ART, "fake.tar"),
        "--delivery-id", "BP-R2-TAR-001", "--out", "{out}", "--json"]},
    {"name": "inspect-unknown-ext-rc2", "args": ["pack", "inspect", "--artifact", os.path.join(ART, "artifact.bin"),
        "--delivery-id", "BP-R2-BIN-001", "--out", "{out}", "--json"]},
    {"name": "inspect-bad-delivery-id-rc3", "args": ["pack", "inspect", "--artifact", WHEEL1,
        "--delivery-id", "CON", "--out", "{out}", "--json"]},
    {"name": "inspect-reserved-ext-rc3", "args": ["pack", "inspect", "--artifact", WHEEL1,
        "--delivery-id", "LPT9.x", "--out", "{out}", "--json"]},
    {"name": "inspect-lookalike-id-json", "args": ["pack", "inspect", "--artifact", WHEEL1,
        "--delivery-id", "CONTRACT-001", "--out", "{out}", "--json"]},
    {"name": "inspect-missing-artifact-rc2", "args": ["pack", "inspect", "--artifact", os.path.join(ART, "nope-0.1.0.whl"),
        "--delivery-id", "BP-R2-NOPE-001", "--out", "{out}", "--json"]},
    {"name": "inspect-broken-wheel-rc2", "args": ["pack", "inspect", "--artifact", BROKEN,
        "--delivery-id", "BP-R2-BROKEN-001", "--out", "{out}", "--json"]},
    {"name": "inspect-foreign-out-rc2", "pre": {"notes.txt": "not a receipt\n"},
     "args": ["pack", "inspect", "--artifact", WHEEL1, "--delivery-id", "BP-R2-INSPECT-001",
        "--out", "{out}", "--json"]},
    # ---- pack accept --------------------------------------------------
    {"name": "accept-simple-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--out", "{out}", "--json"]},
    {"name": "accept-simple-text", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--out", "{out}"]},
    {"name": "accept-config-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--out", "{out}", "--json"]},
    {"name": "accept-config-text", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--out", "{out}"]},
    {"name": "accept-config-only-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_CFGONLY, "--profile", PRO_CFGONLY, "--out", "{out}", "--json"]},
    {"name": "accept-zip-json", "args": ["pack", "accept", "--artifact", BUNDLE,
        "--manifest", MAN_ZIP, "--profile", PRO_ZIP, "--out", "{out}", "--json"]},
    {"name": "accept-zip-text", "args": ["pack", "accept", "--artifact", BUNDLE,
        "--manifest", MAN_ZIP, "--profile", PRO_ZIP, "--out", "{out}"]},
    {"name": "accept-simple-receiver-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--out", "{out}", "--party", "receiver", "--json"]},
    {"name": "accept-simple-receiver-text", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--out", "{out}", "--party", "receiver"]},
    {"name": "accept-missing-entry-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_MISS, "--profile", PRO_MISS, "--out", "{out}", "--json"]},
    {"name": "accept-missing-entry-text", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_MISS, "--profile", PRO_MISS, "--out", "{out}"]},
    {"name": "accept-budget-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_BUDGET, "--profile", PRO_BUDGET, "--out", "{out}", "--json"]},
    {"name": "accept-budget-text", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_BUDGET, "--profile", PRO_BUDGET, "--out", "{out}"]},
    {"name": "accept-unknown-organ-json", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_UNK, "--profile", PRO_UNK, "--out", "{out}", "--json"]},
    {"name": "accept-baseline-noise-json", "args": ["pack", "accept", "--artifact", WHEEL2,
        "--manifest", MAN_BASE2, "--profile", PRO_BASE2, "--baseline", WHEEL1, "--out", "{out}", "--json"]},
    {"name": "accept-baseline-noise-text", "args": ["pack", "accept", "--artifact", WHEEL2,
        "--manifest", MAN_BASE2, "--profile", PRO_BASE2, "--baseline", WHEEL1, "--out", "{out}"]},
    {"name": "accept-baseline-real-json", "args": ["pack", "accept", "--artifact", WHEEL3,
        "--manifest", MAN_BASE3, "--profile", PRO_BASE3, "--baseline", WHEEL1, "--out", "{out}", "--json"]},
    {"name": "accept-baseline-real-text", "args": ["pack", "accept", "--artifact", WHEEL3,
        "--manifest", MAN_BASE3, "--profile", PRO_BASE3, "--baseline", WHEEL1, "--out", "{out}"]},
    {"name": "accept-delivery-mismatch-rc3", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_CFGONLY, "--out", "{out}", "--json"]},
    {"name": "accept-missing-profile-rc2", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", os.path.join(PROFILES, "nope.json"), "--out", "{out}", "--json"]},
    {"name": "accept-bad-profile-schema-rc3", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", IN("profile-bad-schema.json"), "--out", "{out}", "--json"]},
    {"name": "accept-tampered-manifest-rc3", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", IN("manifest-tampered.json"), "--profile", PRO_SIMPLE, "--out", "{out}", "--json"]},
    {"name": "accept-missing-artifact-rc2", "args": ["pack", "accept", "--artifact", os.path.join(ART, "nope-0.1.0.whl"),
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--out", "{out}", "--json"]},
    {"name": "accept-baseline-format-rc2", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--baseline", BUNDLE, "--out", "{out}", "--json"]},
    {"name": "accept-local-path-source-rc3", "args": ["pack", "accept", "--artifact", WHEEL1,
        "--manifest", IN("manifest-local-path.json"), "--profile", PRO_SIMPLE, "--out", "{out}", "--json"]},
    {"name": "accept-foreign-out-rc2", "pre": {"notes.txt": "stray file\n"},
     "args": ["pack", "accept", "--artifact", WHEEL1, "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE,
        "--out", "{out}", "--json"]},
    # ---- receipt verify ------------------------------------------------
    {"name": "verify-simple-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--receipt", IN("simple.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-simple-text", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--receipt", IN("simple.receipt.json"),
        "--out", "{out}"]},
    {"name": "verify-config-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("config.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-config-text", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("config.receipt.json"),
        "--out", "{out}"]},
    {"name": "verify-party-id-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("config.receipt.json"),
        "--out", "{out}", "--party-id", "receipt-auditor", "--json"]},
    {"name": "verify-tampered-summary-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("tampered-summary.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-tampered-summary-text", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("tampered-summary.receipt.json"),
        "--out", "{out}"]},
    {"name": "verify-tampered-finding-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("tampered-finding.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-tampered-finding-text", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("tampered-finding.receipt.json"),
        "--out", "{out}"]},
    {"name": "verify-profile-changed-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", IN("profile-config-changed.json"), "--receipt", IN("config.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-receipt-broken-structure-rc3", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--receipt", IN("broken-structure.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-receipt-broken-counts-text-rc3", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--receipt", IN("broken-counts.receipt.json"),
        "--out", "{out}"]},
    {"name": "verify-delivery-mismatch-rc3", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_CONFIG, "--profile", PRO_CONFIG, "--receipt", IN("simple.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-missing-receipt-rc2", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", PRO_SIMPLE, "--receipt", IN("no-such.receipt.json"),
        "--out", "{out}", "--json"]},
    {"name": "verify-missing-profile-rc2", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", MAN_SIMPLE, "--profile", os.path.join(PROFILES, "nope.json"),
        "--receipt", IN("simple.receipt.json"), "--out", "{out}", "--json"]},
    {"name": "verify-foreign-out-rc2", "pre": {"notes.txt": "stray file\n"},
     "args": ["receipt", "verify", "--artifact", WHEEL1, "--manifest", MAN_SIMPLE,
        "--profile", PRO_SIMPLE, "--receipt", IN("simple.receipt.json"), "--out", "{out}", "--json"]},
    {"name": "verify-manifest-relabelled-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", IN("manifest-relabelled.json"), "--profile", PRO_SIMPLE,
        "--receipt", IN("simple.receipt.json"), "--out", "{out}", "--json"]},
    {"name": "verify-manifest-fact-tampered-json", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", IN("manifest-fact-tampered.json"), "--profile", PRO_SIMPLE,
        "--receipt", IN("simple.receipt.json"), "--out", "{out}", "--json"]},
    {"name": "verify-manifest-relabelled-text", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", IN("manifest-relabelled.json"), "--profile", PRO_SIMPLE,
        "--receipt", IN("simple.receipt.json"), "--out", "{out}"]},
    {"name": "verify-unknown-manifest-rc2", "args": ["receipt", "verify", "--artifact", WHEEL1,
        "--manifest", IN("no-such.manifest.json"), "--profile", PRO_SIMPLE,
        "--receipt", IN("simple.receipt.json"), "--out", "{out}", "--json"]},
]


def main(argv=None) -> int:
    global LEGACY
    default_legacy = LEGACY
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=os.path.join(WORKSPACE, "target", "release", "byteproof.exe"))
    ap.add_argument("--legacy", default=default_legacy)
    ap.add_argument("--only", default="")
    ap.add_argument("--keep", action="store_true", help="keep the scratch output directories")
    args = ap.parse_args(argv)

    LEGACY = args.legacy
    if not os.path.isdir(CORPUS):
        raise SystemExit("missing corpus/r2 — run harness/make_r2_fixtures.py first")
    if not os.path.isfile(args.bin):
        raise SystemExit("missing rust binary: %s" % args.bin)

    prepare_inputs(args.bin)

    total = 0
    failed = 0
    for case in CASES:
        if args.only and args.only not in case["name"]:
            continue
        total += 1
        py_out = os.path.join(SCRATCH, "out", "py", case["name"])
        rs_out = os.path.join(SCRATCH, "out", "rs", case["name"])
        for out_dir in (py_out, rs_out):
            shutil.rmtree(out_dir, ignore_errors=True)
            os.makedirs(out_dir, exist_ok=True)
            for rel, text in case.get("pre", {}).items():
                write_text(os.path.join(out_dir, rel), text)

        py_args = [a.replace("{out}", py_out) for a in case["args"]]
        rs_args = [a.replace("{out}", rs_out) for a in case["args"]]
        py = run([sys.executable, "-m", "byteproof.cli"] + py_args, LEGACY, legacy_env())
        rs = run([args.bin] + rs_args, WORKSPACE, dict(os.environ))
        problems = []
        if py[0] != rs[0]:
            problems.append("exit code: python %s vs rust %s" % (py[0], rs[0]))
        for label, a, b in (("stdout", py[1], rs[1]), ("stderr", py[2], rs[2])):
            if a != b:
                off = first_diff(a, b)
                problems.append("%s differs at byte %d: python %d B vs rust %d B\n     py: %r\n     rs: %r" % (
                    label, off, len(a), len(b),
                    a[max(0, off - 100):off + 160].decode("utf-8", "replace"),
                    b[max(0, off - 100):off + 160].decode("utf-8", "replace")))
        py_files = snapshot(py_out)
        rs_files = snapshot(rs_out)
        for rel in sorted(set(py_files) | set(rs_files)):
            if rel not in py_files:
                problems.append("file only on rust side: %s" % rel)
            elif rel not in rs_files:
                problems.append("file only on python side: %s" % rel)
            elif py_files[rel] != rs_files[rel]:
                off = first_diff(py_files[rel], rs_files[rel])
                problems.append("file %s differs at byte %d (python %d B vs rust %d B)\n     py: %r\n     rs: %r" % (
                    rel, off, len(py_files[rel]), len(rs_files[rel]),
                    py_files[rel][max(0, off - 100):off + 160].decode("utf-8", "replace"),
                    rs_files[rel][max(0, off - 100):off + 160].decode("utf-8", "replace")))
        ok = not problems
        if not ok:
            failed += 1
        print("%-4s %-44s py_rc=%-4s rs_rc=%-4s" % ("PASS" if ok else "FAIL", case["name"], py[0], rs[0]))
        for line in problems:
            print("     " + line)

    if not args.keep:
        shutil.rmtree(os.path.join(SCRATCH, "out"), ignore_errors=True)
    print("== r2: %d cases, %d pass, %d fail ==" % (total, total - failed, failed))
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
