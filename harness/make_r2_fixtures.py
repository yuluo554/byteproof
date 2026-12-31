"""Deterministic R2 fixtures for the legacy-vs-Rust differential harness.

Creates corpus/r2/{artifacts,profiles,manifests}:

* demo-0.1.0-py3-none-any.whl   real wheel with RECORD + config/old.json/new.json
* demo-0.2.0-py3-none-any.whl   same content, different zip mtimes (baseline noise)
* demo-0.3.0-py3-none-any.whl   demo/report.py changed (baseline real diff)
* bundle-0.1.0.zip              plain zip, config pair identical
* broken-0.1.0.whl              not a zip at all (rc2)
* profiles + manifests generated through the legacy CLI (pack inspect).
"""
from __future__ import annotations

import base64
import hashlib
import json
import os
import subprocess
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
KIT = os.path.dirname(HERE)
ROOT = os.path.join(KIT, "corpus", "r2")
ARTIFACTS = os.path.join(ROOT, "artifacts")
PROFILES = os.path.join(ROOT, "profiles")
MANIFESTS = os.path.join(ROOT, "manifests")

def _legacy() -> str:
    marker = os.path.join(HERE, "legacy_path.txt")
    with open(marker, "r", encoding="utf-8") as fh:
        return fh.read().strip()

LEGACY = _legacy()


def b64_sha(data: bytes) -> str:
    return base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode("ascii").rstrip("=")


def record_text(files: dict[str, bytes], dist_info: str) -> bytes:
    rows = []
    for path in sorted(files):
        data = files[path]
        rows.append("%s,sha256=%s,%d" % (path, b64_sha(data), len(data)))
    rows.append("%s/RECORD,," % dist_info)
    return ("\n".join(rows) + "\n").encode("utf-8")


def write_zip(path: str, members, compress=zipfile.ZIP_DEFLATED):
    if os.path.exists(path):
        os.remove(path)
    with zipfile.ZipFile(path, "w") as zf:
        for name, data, mode, dt, cs in members:
            info = zipfile.ZipInfo(name, date_time=dt)
            info.compress_type = compress
            info.create_system = cs
            info.external_attr = mode << 16
            zf.writestr(info, data)


def wheel_members(version: str, report_src: str, dt):
    dist = "demo-%s.dist-info" % version
    files = {
        "demo/__init__.py": ("__version__ = %r\n" % version).encode("utf-8"),
        "demo/report.py": report_src.encode("utf-8"),
        "%s/METADATA" % dist: (
            "Metadata-Version: 2.1\nName: demo\nVersion: %s\nSummary: fixture wheel\n" % version
        ).encode("utf-8"),
        "%s/WHEEL" % dist: b"Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    }
    files["config/old.json"] = OLD_CONFIG
    files["config/new.json"] = NEW_CONFIG
    files["%s/RECORD" % dist] = record_text(files, dist)
    order = ["demo/"] + sorted(files)
    members = []
    for name in order:
        if name.endswith("/"):
            members.append((name, b"", 0o40755, dt, 3))
            continue
        members.append((name, files[name], 0o100644, dt, 3))
    return members


REPORT_V1 = 'def summarize(rows):\n    return {"count": len(rows), "bytes": sum(len(r) for r in rows)}\n'
REPORT_V3 = 'def summarize(rows):\n    return {"count": len(rows), "bytes": sum(len(r) for r in rows), "v": 2}\n'

OLD_CONFIG = b'''{
  "server": {"port": 8080, "timeout": "30s", "workers": 4},
  "resources": {"limits": {"memory": "512Mi", "cpu": "500m"}, "requests": {"memory": "256Mi", "cpu": "250m"}},
  "logging": {"level": "info"},
  "image": {"repository": "registry.example/demo", "tag": "0.1.0"}
}
'''

NEW_CONFIG = b'''{
  "server": {"port": 8080, "timeout": "45s", "workers": 4},
  "resources": {"limits": {"memory": "256Mi", "cpu": "500m"}, "requests": {"memory": "256Mi", "cpu": "250m"}},
  "logging": {"level": "debug"},
  "image": {"repository": "registry.example/demo", "tag": "0.2.0"},
  "featureFlags": {"canary": true}
}
'''

SAME_CONFIG = b'{"server": {"port": 8080}, "name": "bundle"}\n'

DT1 = (2024, 1, 2, 3, 4, 5)
DT2 = (2024, 1, 2, 4, 4, 5)
DT3 = (2024, 1, 2, 5, 4, 5)
DT4 = (2024, 2, 2, 3, 4, 5)


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run_legacy(args):
    env = dict(os.environ)
    env["PYTHONPATH"] = os.path.join(LEGACY, "src")
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    proc = subprocess.run([sys.executable, "-m", "byteproof.cli"] + args, cwd=LEGACY, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode != 0:
        raise SystemExit("legacy inspect failed: %s %r" % (proc.returncode, proc.stderr.decode("utf-8", "replace")))
    return proc.stdout.decode("utf-8")


def write_json(path: str, payload) -> None:
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(payload, fh, ensure_ascii=False, indent=2)
        fh.write("\n")


def profile(delivery_id, fmt, required_entries, required_auditors, optional=None, budget=None, meta=None, zip_budget=None):
    metadata = meta or [
        {"fact": "zip.mtime", "class": "T1"},
        {"fact": "zip.external_attr", "class": "T2"},
        {"fact": "zip.create_system", "class": "T3"},
    ]
    payload = {
        "schema": "byteproof.r2.profile/1",
        "delivery_id": delivery_id,
        "policy": {"id": "byteproof.acceptance", "version": "1"},
        "scope": {
            "artifact_format": fmt,
            "required_entries": required_entries,
            "required_auditors": required_auditors,
        },
        "allowances": {
            "metadata_facts": metadata,
            "budget": budget if budget is not None else ["T1", "T2", "T3"],
            "content_hash_change": "never",
            "unknown_entries": "block",
            "unknown_facts": "block",
        },
        "coverage_policy": {
            "required_manifest_coverage": "complete",
            "missing_reader": "incomplete",
            "missing_required_entry": "rejected",
        },
        "budget": zip_budget or {"max_entries": 10000, "max_entry_bytes": 67108864, "max_total_bytes": 268435456},
    }
    if optional is not None:
        payload["scope"]["optional_auditors"] = optional
    return payload


def entry(path, artifact_path, reason):
    with zipfile.ZipFile(artifact_path) as zf:
        data = zf.read(path)
    return {"path": path, "sha256": hashlib.sha256(data).hexdigest(), "reason": reason}


def main() -> int:
    for d in (ARTIFACTS, PROFILES, MANIFESTS):
        os.makedirs(d, exist_ok=True)

    wheel1 = os.path.join(ARTIFACTS, "demo-0.1.0-py3-none-any.whl")
    wheel2 = os.path.join(ARTIFACTS, "demo-0.2.0-py3-none-any.whl")
    wheel3 = os.path.join(ARTIFACTS, "demo-0.3.0-py3-none-any.whl")
    bundle = os.path.join(ARTIFACTS, "bundle-0.1.0.zip")
    broken = os.path.join(ARTIFACTS, "broken-0.1.0.whl")

    write_zip(wheel1, wheel_members("0.1.0", REPORT_V1, DT1))
    write_zip(wheel2, wheel_members("0.2.0", REPORT_V1, DT2))
    write_zip(wheel3, wheel_members("0.3.0", REPORT_V3, DT3))
    write_zip(bundle, [
        ("README.md", b"# bundle fixture\n", 0o100644, DT4, 3),
        ("config/old.json", SAME_CONFIG, 0o100644, DT4, 3),
        ("config/new.json", SAME_CONFIG, 0o100644, DT4, 3),
    ])
    with open(broken, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("this is not a zip archive\n")

    # ---- profiles -------------------------------------------------------
    w1 = wheel1
    simple_entries = [
        entry("demo/__init__.py", w1, "demo 入口包"),
        entry("demo-0.1.0.dist-info/RECORD", w1, "安装记录"),
    ]
    drift_auditor = {
        "organ": "artifact-drift",
        "version": "1",
        "required": True,
        "input_adapter": "artifact-drift.container-facts/1",
        "required_checks": ["drift-t1", "drift-t12"],
    }
    config_auditor = {
        "organ": "config-drift",
        "version": "1",
        "required": True,
        "input_adapter": "config-drift.json-pair/1",
        "required_checks": ["cfg-gate", "cfg-summary", "cfg-resource-shrink"],
    }

    write_json(os.path.join(PROFILES, "profile-simple.json"), profile(
        "BP-R2-SIMPLE-001", "wheel", simple_entries, [drift_auditor],
        optional=[{"organ": "version-audit", "version": "1", "required": False}],
    ))
    write_json(os.path.join(PROFILES, "profile-config.json"), profile(
        "BP-R2-CONFIG-001", "wheel",
        [entry("config/old.json", w1, "旧配置"), entry("config/new.json", w1, "新配置")],
        [config_auditor, drift_auditor],
    ))
    write_json(os.path.join(PROFILES, "profile-config-only.json"), profile(
        "BP-R2-CFGONLY-001", "wheel",
        [entry("config/new.json", w1, "新配置")],
        [config_auditor],
    ))
    write_json(os.path.join(PROFILES, "profile-missing.json"), profile(
        "BP-R2-MISS-001", "wheel",
        [
            entry("demo/__init__.py", w1, "demo 入口包"),
            {"path": "demo/missing.py", "sha256": "0" * 64, "reason": "必需但不存在"},
        ],
        [drift_auditor],
    ))
    write_json(os.path.join(PROFILES, "profile-budget.json"), profile(
        "BP-R2-BUDGET-001", "wheel", simple_entries, [drift_auditor],
        zip_budget={"max_entries": 3, "max_entry_bytes": 32, "max_total_bytes": 64},
    ))
    write_json(os.path.join(PROFILES, "profile-zip.json"), profile(
        "BP-R2-ZIP-001", "zip",
        [entry("config/old.json", bundle, "旧配置"), entry("config/new.json", bundle, "新配置")],
        [config_auditor],
    ))
    write_json(os.path.join(PROFILES, "profile-base2.json"), profile(
        "BP-R2-BASE-002", "wheel",
        [entry("demo/__init__.py", wheel2, "demo 入口包"), entry("demo-0.2.0.dist-info/RECORD", wheel2, "安装记录")],
        [drift_auditor],
    ))
    write_json(os.path.join(PROFILES, "profile-base3.json"), profile(
        "BP-R2-BASE-003", "wheel",
        [entry("demo/__init__.py", wheel3, "demo 入口包"), entry("demo-0.3.0.dist-info/RECORD", wheel3, "安装记录")],
        [drift_auditor],
    ))
    # unknown organ adapter -> missing_reader, incomplete
    write_json(os.path.join(PROFILES, "profile-unknown-organ.json"), profile(
        "BP-R2-UNK-001", "wheel", simple_entries,
        [{"organ": "version-audit", "version": "1", "required": True,
          "input_adapter": "version-audit.lock/1", "required_checks": ["ver-pin"]}],
    ))

    # ---- manifests (legacy pack inspect) --------------------------------
    jobs = [
        ("BP-R2-SIMPLE-001", wheel1, "demo-0.1.0-py3-none-any.whl", ["--source-label", "fixture:demo-0.1.0", "--build-command", "python -m build"]),
        ("BP-R2-CONFIG-001", wheel1, "demo-0.1.0-py3-none-any.whl", ["--source-label", "fixture:demo-0.1.0"]),
        ("BP-R2-CFGONLY-001", wheel1, "demo-0.1.0-py3-none-any.whl", []),
        ("BP-R2-MISS-001", wheel1, "demo-0.1.0-py3-none-any.whl", []),
        ("BP-R2-BUDGET-001", wheel1, "demo-0.1.0-py3-none-any.whl", []),
        ("BP-R2-ZIP-001", bundle, "bundle-0.1.0.zip", ["--source-label", "fixture:bundle"]),
        ("BP-R2-BASE-002", wheel2, "demo-0.2.0-py3-none-any.whl", []),
        ("BP-R2-BASE-003", wheel3, "demo-0.3.0-py3-none-any.whl", []),
        ("BP-R2-UNK-001", wheel1, "demo-0.1.0-py3-none-any.whl", []),
    ]
    for delivery_id, artifact, name, extra in jobs:
        out = os.path.join(ROOT, "_tmp_inspect")
        os.makedirs(out, exist_ok=True)
        run_legacy(["pack", "inspect", "--artifact", artifact, "--delivery-id", delivery_id, "--out", out, "--json"] + extra)
        produced = os.path.join(out, "%s.manifest.json" % delivery_id)
        target = os.path.join(MANIFESTS, "%s.manifest.json" % delivery_id)
        with open(produced, "rb") as src, open(target, "wb") as dst:
            dst.write(src.read())
    import shutil
    shutil.rmtree(os.path.join(ROOT, "_tmp_inspect"), ignore_errors=True)
    print("r2 fixtures written to", ROOT)
    return 0


if __name__ == "__main__":
    sys.exit(main())
