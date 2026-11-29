"""R2.1a ``pack inspect`` / ``pack accept`` 的判定面测试。

覆盖四类判据：

1. **真实容器**：测试里的 wheel/zip 由 ``zipfile`` + 手写 ``RECORD`` 构造，是真实 zip 容器，
   不是"预解析 JSON 冒充工件"；``pack inspect`` 从字节重算条目 hash 与 RECORD；
2. **篡改/噪声矩阵**：内容篡改 -> rejected 且定位到 path/entry_id/field；仅 mtime 噪声 +
   profile 允许 T1 -> accepted；不允许 T1 -> drift-unbudgeted rejected；
3. **三态闭包**：缺必需条目 -> rejected；manifest incomplete / 读取器缺失 -> incomplete；
   ``accepted`` 不得与 ``incomplete`` / ``error`` 并存（回执自检独立跑一遍）；
4. **落盘边界**：``.staging/`` 先写、校验失败不覆盖旧最终件、目录只允许四类后缀。

``receipt verify`` 属 R2.1b，本文件不测（也不假装测过）。
"""

from __future__ import annotations

import base64
import hashlib
import json
import sys
import zipfile
from dataclasses import replace
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "src"
if str(SRC) not in sys.path:
    sys.path.insert(0, str(SRC))

from byteproof import cli  # noqa: E402
from byteproof.auditors.artifact_drift import PACK as DRIFT_PACK  # noqa: E402
from byteproof.core.ledger import (  # noqa: E402
    EXIT_BLOCKED,
    EXIT_CONTRACT,
    EXIT_INPUT,
    EXIT_OK,
    ContractError,
)
from byteproof.core.registry import Pack  # noqa: E402
from byteproof.pack import accept as accept_mod  # noqa: E402
from byteproof.pack import contract, reader, store  # noqa: E402

DELIVERY = "BP-R2-TEST-001"
DIST = "demo-1.0.dist-info"
DEFAULT_MTIME = (2026, 1, 2, 3, 4, 5)
BASE_FILES = {
    "demo/__init__.py": b"VALUE = 1\n",
    "demo/core.py": b"def run():\n    return 1\n",
    DIST + "/METADATA": b"Metadata-Version: 2.1\nName: demo\n",
}
SCHEMA_DIR = ROOT / "docs" / "schemas"


# ── 真实容器与对象夹具 ──────────────────────────────────────────────────────
def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _record_text(files, record_path, broken=None):
    lines = []
    for path, data in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode().rstrip("=")
        if broken and path == broken[0]:
            digest = broken[1]
        lines.append("%s,sha256=%s,%d" % (path, digest, len(data)))
    lines.append("%s,," % record_path)
    return "\n".join(lines) + "\n"


def make_wheel(
    path,
    files=None,
    *,
    mtime=DEFAULT_MTIME,
    create_system=0,
    perm=0o644,
    other_bits=0,
    extra=None,
    broken_record=None,
):
    path = Path(path)
    payload = dict(files or BASE_FILES)
    all_files = dict(payload)
    all_files.update(extra or {})
    record_path = "%s/RECORD" % DIST
    all_files[record_path] = _record_text(all_files, record_path, broken_record).encode()
    with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
        for name in sorted(all_files):
            info = zipfile.ZipInfo(name, date_time=mtime)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = create_system
            info.external_attr = (perm << 16) | other_bits
            archive.writestr(info, all_files[name])
    return path


def make_zip(path, files=None):
    path = Path(path)
    with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in sorted((files or BASE_FILES).items()):
            archive.writestr(name, data)
    return path


def read_json(path):
    with Path(path).open("r", encoding="utf-8") as handle:
        return json.load(handle)


def write_json(path, payload):
    with Path(path).open("w", encoding="utf-8") as handle:
        json.dump(payload, handle, ensure_ascii=False, indent=2)
    return Path(path)


def inspect_wheel(tmp_path, wheel, name="out-inspect", delivery=DELIVERY):
    out = Path(tmp_path) / name
    out.mkdir(parents=True, exist_ok=True)
    rc = cli.main(
        [
            "pack",
            "inspect",
            "--artifact",
            str(wheel),
            "--delivery-id",
            delivery,
            "--out",
            str(out),
            "--source-label",
            "test fixture",
            "--build-command",
            "zipfile 构造",
        ]
    )
    manifest_path = out / ("%s.manifest.json" % delivery)
    manifest = read_json(manifest_path) if manifest_path.is_file() else None
    return rc, manifest, out


def make_profile(required, *, budget=(), metadata=(), fmt="wheel", organ="artifact-drift",
                 adapter="artifact-drift.container-facts/1", checks=("drift-t12",), version="1",
                 delivery=DELIVERY):
    return {
        "schema": "byteproof.r2.profile/1",
        "delivery_id": delivery,
        "policy": {"id": "byteproof.acceptance", "version": "1"},
        "scope": {
            "artifact_format": fmt,
            "required_entries": [
                {"path": path, "sha256": sha, "reason": "验收必需条目"} for path, sha in required
            ],
            "required_auditors": [
                {
                    "organ": organ,
                    "version": version,
                    "required": True,
                    "input_adapter": adapter,
                    "required_checks": list(checks),
                }
            ],
        },
        "allowances": {
            "metadata_facts": [dict(item) for item in metadata],
            "budget": list(budget),
            "content_hash_change": "never",
            "unknown_entries": "block",
            "unknown_facts": "block",
        },
        "coverage_policy": {
            "required_manifest_coverage": "complete",
            "missing_reader": "incomplete",
            "missing_required_entry": "rejected",
        },
        "budget": {"max_entries": 10000, "max_entry_bytes": 33554432, "max_total_bytes": 134217728},
    }


def run_accept(tmp_path, artifact, manifest_path, profile_path, name="out-accept", baseline=None, party="sender"):
    out = Path(tmp_path) / name
    out.mkdir(parents=True, exist_ok=True)
    argv = [
        "pack",
        "accept",
        "--artifact",
        str(artifact),
        "--manifest",
        str(manifest_path),
        "--profile",
        str(profile_path),
        "--out",
        str(out),
        "--party",
        party,
    ]
    if baseline is not None:
        argv += ["--baseline", str(baseline)]
    rc = cli.main(argv)
    receipt_path = out / ("%s.receipt.json" % DELIVERY)
    return rc, (read_json(receipt_path) if receipt_path.is_file() else None), out


@pytest.fixture
def wheel_case(tmp_path):
    """原始 wheel + inspect 出的 manifest + 期望两个必需条目的 profile。"""
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    rc, manifest, out = inspect_wheel(tmp_path, wheel)
    assert rc == EXIT_OK
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    required = [("demo/__init__.py", shas["demo/__init__.py"]), ("demo/core.py", shas["demo/core.py"])]
    profile_path = write_json(Path(tmp_path) / "profile.json", make_profile(required))
    return {
        "wheel": wheel,
        "manifest": manifest,
        "manifest_path": out / ("%s.manifest.json" % DELIVERY),
        "profile_path": profile_path,
        "required": required,
        "shas": shas,
        "root": Path(tmp_path),
    }


# ── pack inspect ───────────────────────────────────────────────────────────
def test_inspect_wheel_complete_manifest(tmp_path, wheel_case):
    manifest = wheel_case["manifest"]
    assert manifest["schema"] == contract.MANIFEST_SCHEMA
    assert manifest["real_artifact"] is True
    assert manifest["delivery_id"] == DELIVERY
    assert manifest["artifact"]["format"] == "wheel"
    assert manifest["artifact"]["size_bytes"] == wheel_case["wheel"].stat().st_size
    assert manifest["artifact"]["sha256"] == reader.file_sha256(str(wheel_case["wheel"]))
    assert manifest["reader"]["mode"] == "read-only"
    assert manifest["reader"]["artifact_unchanged"] is True
    assert manifest["reader"]["artifact_sha256_before"] == manifest["artifact"]["sha256"]
    assert manifest["reader"]["artifact_sha256_after"] == manifest["artifact"]["sha256"]
    coverage = manifest["coverage"]
    assert coverage["status"] == "complete"
    assert coverage["entries_read"] == coverage["entries_total"] == 4
    assert coverage["unread_regions"] == [] and coverage["unsupported"] == []
    assert manifest["format_facts"]["wheel.record_verified"] is True
    assert manifest["format_facts"]["wheel.record_rows"] == 4
    paths = [entry["path"] for entry in manifest["entries"]]
    assert paths == sorted(paths, key=lambda value: value.encode("utf-8"))
    with zipfile.ZipFile(str(wheel_case["wheel"]), "r") as archive:
        raw = {entry["path"]: archive.read(entry["path"]) for entry in manifest["entries"]}
    for entry in manifest["entries"]:
        assert entry["id"] == "%s:%s!/%s" % ("wheel", manifest["artifact"]["sha256"], entry["path"])
        assert entry["sha256"] == _sha(raw[entry["path"]])
        assert {"zip.mtime", "zip.external_attr", "zip.create_system"} <= set(entry["facts"])
    derived = manifest["derived_from"]
    assert derived["wheel_filename"] == "demo-1.0-py3-none-any.whl"
    assert not contract.LOCAL_PATH_RE.search(derived["source"])


def test_inspect_is_deterministic(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    _, _, out_a = inspect_wheel(tmp_path, wheel, name="out-a")
    _, _, out_b = inspect_wheel(tmp_path, wheel, name="out-b")
    name = "%s.manifest.json" % DELIVERY
    assert (out_a / name).read_bytes() == (out_b / name).read_bytes()


def test_inspect_record_mismatch_marks_incomplete(tmp_path):
    wheel = make_wheel(
        Path(tmp_path) / "demo-1.0-py3-none-any.whl", broken_record=("demo/core.py", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
    )
    rc, manifest, _ = inspect_wheel(tmp_path, wheel)
    assert rc == EXIT_BLOCKED
    assert manifest["coverage"]["status"] == "incomplete"
    assert manifest["format_facts"]["wheel.record_verified"] is False
    reasons = [item["reason"] for item in manifest["format_facts"]["wheel.record_mismatches"]]
    assert "row_hash_mismatch" in reasons
    assert any(region["kind"] == "record_mismatch" for region in manifest["coverage"]["unread_regions"])


def test_inspect_unsafe_entry_path_is_unsupported(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl", extra={"../evil.py": b"x"})
    rc, manifest, _ = inspect_wheel(tmp_path, wheel)
    assert rc == EXIT_BLOCKED
    assert manifest["coverage"]["status"] == "incomplete"
    assert any(region["kind"] == "unsafe_entry_path" for region in manifest["coverage"]["unsupported"])
    assert manifest["coverage"]["entries_read"] < manifest["coverage"]["entries_total"]


def test_inspect_zip_container_complete(tmp_path):
    archive = make_zip(Path(tmp_path) / "demo-1.0.zip")
    rc, manifest, _ = inspect_wheel(tmp_path, archive)
    assert rc == EXIT_OK
    assert manifest["artifact"]["format"] == "zip"
    assert manifest["coverage"]["status"] == "complete"
    assert "wheel.record_verified" not in manifest["format_facts"]


@pytest.mark.parametrize("bad", ["not-a-zip.bin", "artifact.tar"])
def test_inspect_rejects_unreadable_or_unsupported_container(tmp_path, bad):
    target = Path(tmp_path) / bad
    target.write_bytes(b"not a zip at all")
    rc = cli.main(
        ["pack", "inspect", "--artifact", str(target), "--delivery-id", DELIVERY, "--out", str(Path(tmp_path) / "out")]
    )
    assert rc == EXIT_INPUT
    assert not (Path(tmp_path) / "out" / ("%s.manifest.json" % DELIVERY)).exists()


def test_inspect_output_dir_whitelist(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    out = Path(tmp_path) / "out"
    out.mkdir()
    (out / "evil.txt").write_text("x", encoding="utf-8")
    rc = cli.main(["pack", "inspect", "--artifact", str(wheel), "--delivery-id", DELIVERY, "--out", str(out)])
    assert rc == EXIT_INPUT
    assert sorted(item.name for item in out.iterdir()) == ["evil.txt"]


@pytest.mark.parametrize("delivery", ["CON", "con.txt", "LPT9.x", "AUX", "NUL"])
def test_inspect_reserved_delivery_id_is_contract_breach(tmp_path, delivery):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    rc, manifest, _ = inspect_wheel(tmp_path, wheel, delivery=delivery)
    assert rc == EXIT_CONTRACT
    assert manifest is None


@pytest.mark.parametrize("delivery", ["CONTRACT-001", "COM10", "NULL_POINT", "CONS", "A.B"])
def test_inspect_reserved_name_lookalikes_accepted(tmp_path, delivery):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    rc, manifest, _ = inspect_wheel(tmp_path, wheel, delivery=delivery)
    assert rc == EXIT_OK
    assert manifest["delivery_id"] == delivery


def test_inspect_rejects_absolute_source_label(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    out = Path(tmp_path) / "out"
    out.mkdir()
    # 运行时拼出盘符绝对路径：本文件不落可被脱敏门命中的字面量
    absolute_label = ":".join(["D", "\\build\\demo-1.0.whl"])
    rc = cli.main(
        [
            "pack",
            "inspect",
            "--artifact",
            str(wheel),
            "--delivery-id",
            DELIVERY,
            "--out",
            str(out),
            "--source-label",
            absolute_label,
        ]
    )
    assert rc == EXIT_CONTRACT
    assert not (out / ("%s.manifest.json" % DELIVERY)).exists()


def test_inspect_max_entries_limit_marks_incomplete(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    _, manifest, _ = inspect_wheel(tmp_path, wheel, name="out-limits")
    limits = dict(manifest["coverage"]["limits"])
    limits["max_entries"] = 1
    reading = reader.read_entries(str(wheel), limits=limits)
    assert reading["coverage_status"] == "incomplete"
    assert any(region["kind"] == "entries_over_limit" for region in reading["unread_regions"] + reading["unsupported"])


def test_inspect_wheel_without_record_is_incomplete(tmp_path):
    wheel = Path(tmp_path) / "demo-1.0-py3-none-any.whl"
    with zipfile.ZipFile(str(wheel), "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in sorted(BASE_FILES.items()):
            archive.writestr(name, data)
    rc, manifest, _ = inspect_wheel(tmp_path, wheel)
    assert rc == EXIT_BLOCKED
    assert manifest["coverage"]["status"] == "incomplete"
    assert manifest["format_facts"]["wheel.record_verified"] is False
    assert manifest["format_facts"]["wheel.record_mismatches"][0]["reason"] == "record_missing"


def test_inspect_duplicate_entry_names_unsupported(tmp_path):
    import warnings

    wheel = Path(tmp_path) / "demo-1.0-py3-none-any.whl"
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        with zipfile.ZipFile(str(wheel), "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("demo/core.py", b"one")
            archive.writestr("demo/core.py", b"two")
    rc, manifest, _ = inspect_wheel(tmp_path, wheel)
    assert rc == EXIT_BLOCKED
    assert any(region["kind"] == "duplicate_entry_path" for region in manifest["coverage"]["unsupported"])


def test_inspect_directory_entry_is_file_kind_dir(tmp_path):
    wheel = Path(tmp_path) / "demo-1.0-py3-none-any.whl"
    with zipfile.ZipFile(str(wheel), "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("demo/", b"")
        for name, data in sorted(BASE_FILES.items()):
            archive.writestr(name, data)
    manifest = reader.read_entries(str(wheel))
    kinds = {entry["path"]: entry["kind"] for entry in manifest["entries"]}
    assert kinds["demo"] == "dir"
    assert manifest["unsupported"] == []


def test_accept_truncated_artifact_is_input_error(tmp_path, wheel_case):
    truncated = Path(tmp_path) / "demo-1.0-py3-none-any.whl"
    truncated.write_bytes(wheel_case["wheel"].read_bytes()[:64])
    rc = cli.main(
        [
            "pack",
            "accept",
            "--artifact",
            str(truncated),
            "--manifest",
            str(wheel_case["manifest_path"]),
            "--profile",
            str(wheel_case["profile_path"]),
            "--out",
            str(Path(tmp_path) / "out-truncated"),
        ]
    )
    # 整件 sha 已变 -> identity 违约（3）；未变但不可解析时才会落到 2，两条都不得 accepted
    assert rc in (EXIT_INPUT, EXIT_CONTRACT)


def test_manifest_entries_out_of_order_is_contract_breach(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    broken["entries"] = list(reversed(broken["entries"]))
    with pytest.raises(contract.ContractBreach):
        contract.validate_manifest(broken)


def test_inspect_detects_artifact_change_during_read(tmp_path, monkeypatch):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    calls = {"count": 0}
    real = reader.file_sha256

    def flaky(path):
        calls["count"] += 1
        digest = real(path)
        return digest if calls["count"] % 2 else "0" * 64

    monkeypatch.setattr(reader, "file_sha256", flaky)
    with pytest.raises(contract.ContractBreach):
        reader.read_entries(str(wheel))


def test_inspect_publishes_and_cleans_staging(tmp_path, wheel_case):
    out = wheel_case["root"] / "out-inspect"
    staging = out / contract.STAGING_DIR
    assert staging.is_dir()
    assert list(staging.iterdir()) == []
    assert (out / ("%s.manifest.json" % DELIVERY)).is_file()


# ── pack accept 正例 / 摘要 ────────────────────────────────────────────────
def test_accept_accepted_receipt(tmp_path, wheel_case):
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"]
    )
    assert rc == EXIT_OK
    assert receipt["schema"] == contract.RECEIPT_SCHEMA
    assert receipt["status"] == "accepted"
    assert receipt["exit_code"] == 0
    coverage = receipt["coverage"]
    assert coverage["manifest_status"] == "complete"
    assert [item["status"] for item in coverage["required_entries"]] == ["checked", "checked"]
    assert coverage["summary"] == {
        "required_entry_total": 2,
        "required_entry_checked": 2,
        "required_auditor_total": 1,
        "required_auditor_checked": 1,
        "status": "complete",
    }
    assert [(item["organ"], item["status"]) for item in coverage["auditors"]] == [("artifact-drift", "checked")]
    assert receipt["result"]["error_count"] == 0
    assert receipt["result"]["blocking_reasons"] == []
    assert receipt["result"]["incomplete_reasons"] == []
    assert [(finding["rule_id"], finding["severity"]) for finding in receipt["findings"]] == [("drift-cause", "info")]
    evidence = receipt["findings"][0]["evidence"]
    assert evidence["residue_bytes"] == 0
    assert evidence["minimal_cause_set"] == []
    assert receipt["comparison"]["agreement"] == "not_compared"
    assert receipt["comparison"]["counterpart"]["receipt_digest"] == receipt["receipt_digest"]
    assert receipt["identity"]["artifact"]["sha256"] == reader.file_sha256(str(wheel_case["wheel"]))
    contract.validate_receipt(receipt)


def test_accept_digest_stable_and_party_independent(tmp_path, wheel_case):
    rc_a, receipt_a, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"], name="out-a"
    )
    rc_b, receipt_b, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"], name="out-b"
    )
    rc_c, receipt_c, _ = run_accept(
        tmp_path,
        wheel_case["wheel"],
        wheel_case["manifest_path"],
        wheel_case["profile_path"],
        name="out-c",
        party="receiver",
    )
    assert (rc_a, rc_b, rc_c) == (EXIT_OK, EXIT_OK, EXIT_OK)
    assert receipt_a["receipt_digest"] == receipt_b["receipt_digest"] == receipt_c["receipt_digest"]
    assert receipt_a["party"]["side"] == "sender"
    assert receipt_c["party"]["side"] == "receiver"
    assert receipt_c["comparison"]["counterpart"]["side"] == "sender"


def test_receipt_digest_excludes_party_and_comparison(wheel_case, tmp_path):
    _, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"]
    )
    digest = receipt["receipt_digest"]
    mutated = json.loads(json.dumps(receipt))
    mutated["party"] = {"side": "receiver", "party_id": "receiver", "tool": "other tool"}
    mutated["parties"]["receiver"] = {"party_id": "receiver", "tool": "other tool"}
    mutated["comparison"] = {
        "counterpart": {"side": "sender", "receipt_digest": "1" * 64, "status": "rejected"},
        "agreement": "not_compared",
        "first_divergence": None,
    }
    assert contract.receipt_digest(mutated) == digest


def test_accept_json_output_is_receipt(tmp_path, wheel_case, capsys):
    rc = cli.main(
        [
            "pack",
            "accept",
            "--artifact",
            str(wheel_case["wheel"]),
            "--manifest",
            str(wheel_case["manifest_path"]),
            "--profile",
            str(wheel_case["profile_path"]),
            "--out",
            str(Path(tmp_path) / "out-json"),
            "--json",
        ]
    )
    payload = json.loads(capsys.readouterr().out)
    assert rc == EXIT_OK
    assert payload["status"] == "accepted"
    assert payload["receipt_digest"] == contract.receipt_digest(payload)


def test_accept_without_baseline_states_manifest_basis(tmp_path, wheel_case):
    _, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"]
    )
    auditor = receipt["coverage"]["auditors"][0]
    assert any("无 --baseline" in note for note in auditor["notes"])


# ── 内容篡改 ────────────────────────────────────────────────────────────────
def test_accept_content_tamper_rejected_with_location(tmp_path, wheel_case):
    tampered = make_wheel(
        Path(tmp_path) / "demo-tampered-py3-none-any.whl",
        files={**BASE_FILES, "demo/__init__.py": b"VALUE = 2\n"},
    )
    rc_inspect, manifest, out = inspect_wheel(tmp_path, tampered, name="out-tampered")
    assert rc_inspect == EXIT_OK
    rc, receipt, _ = run_accept(
        tmp_path, tampered, out / ("%s.manifest.json" % DELIVERY), wheel_case["profile_path"], name="out-accept-t"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    assert "required_entry_hash_mismatch" in receipt["result"]["blocking_reasons"]
    entries = {item["path"]: item for item in receipt["coverage"]["required_entries"]}
    assert entries["demo/__init__.py"]["status"] == "hash_mismatch"
    assert entries["demo/core.py"]["status"] == "checked"
    finding = [item for item in receipt["findings"] if item["rule_id"] == "required-entry-hash-mismatch"][0]
    assert finding["organ"] == "acceptance"
    assert finding["severity"] == "error" and finding["blocking"] is True
    assert finding["location"]["path"] == "demo/__init__.py"
    assert finding["location"]["entry_id"].endswith("!/demo/__init__.py")
    assert finding["location"]["field"] == "sha256"
    assert manifest["artifact"]["sha256"] != wheel_case["manifest"]["artifact"]["sha256"]


def test_accept_content_tamper_with_baseline_emits_t12(tmp_path, wheel_case):
    tampered = make_wheel(
        Path(tmp_path) / "demo-tampered-py3-none-any.whl",
        files={**BASE_FILES, "demo/__init__.py": b"VALUE = 2\n"},
    )
    _, manifest, out = inspect_wheel(tmp_path, tampered, name="out-tampered-base")
    rc, receipt, _ = run_accept(
        tmp_path,
        tampered,
        out / ("%s.manifest.json" % DELIVERY),
        wheel_case["profile_path"],
        name="out-accept-base",
        baseline=wheel_case["wheel"],
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    t12 = [item for item in receipt["findings"] if item["rule_id"] == "drift-t12"]
    assert t12 and all(item["severity"] == "error" and item["blocking"] for item in t12)
    located = [item for item in t12 if item["location"].get("path") == "demo/__init__.py"]
    assert located
    assert located[0]["location"]["entry_id"].endswith("!/demo/__init__.py")
    assert located[0]["location"]["field"] == "content"
    assert "error_finding" in receipt["result"]["blocking_reasons"]


def test_accept_non_required_content_change_needs_baseline(tmp_path, wheel_case):
    changed = make_wheel(
        Path(tmp_path) / "demo-extra-py3-none-any.whl",
        extra={"demo/extra.py": b"X = 1\n"},
    )
    _, manifest, out = inspect_wheel(tmp_path, changed, name="out-extra")
    rc, receipt, _ = run_accept(
        tmp_path, changed, out / ("%s.manifest.json" % DELIVERY), wheel_case["profile_path"], name="out-extra-a"
    )
    assert rc == EXIT_OK and receipt["status"] == "accepted"
    rc, receipt, _ = run_accept(
        tmp_path,
        changed,
        out / ("%s.manifest.json" % DELIVERY),
        wheel_case["profile_path"],
        name="out-extra-b",
        baseline=wheel_case["wheel"],
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    assert any(
        item["rule_id"] == "drift-t12" and item["location"].get("path") == "demo/extra.py"
        for item in receipt["findings"]
    )


# ── 元数据噪声 / budget ────────────────────────────────────────────────────
def test_accept_mtime_noise_allowed_by_budget(tmp_path, wheel_case):
    noisy = make_wheel(Path(tmp_path) / "demo-noise-py3-none-any.whl", mtime=(2026, 3, 3, 6, 7, 8))
    _, _, out = inspect_wheel(tmp_path, noisy, name="out-noise")
    profile = make_profile(
        wheel_case["required"],
        budget=["T1"],
        metadata=[{"fact": "zip.mtime", "class": "T1"}],
    )
    profile_path = write_json(Path(tmp_path) / "profile-t1.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path,
        noisy,
        out / ("%s.manifest.json" % DELIVERY),
        profile_path,
        name="out-noise-t1",
        baseline=wheel_case["wheel"],
    )
    assert rc == EXIT_OK
    assert receipt["status"] == "accepted"
    assert receipt["result"]["blocking_reasons"] == []
    rules = {(item["rule_id"], item["severity"]) for item in receipt["findings"]}
    assert ("drift-t1", "warn") in rules
    assert ("drift-unbudgeted", "error") not in rules


def test_accept_mtime_noise_without_budget_is_rejected(tmp_path, wheel_case):
    noisy = make_wheel(Path(tmp_path) / "demo-noise-py3-none-any.whl", mtime=(2026, 3, 3, 6, 7, 8))
    _, _, out = inspect_wheel(tmp_path, noisy, name="out-noise2")
    rc, receipt, _ = run_accept(
        tmp_path,
        noisy,
        out / ("%s.manifest.json" % DELIVERY),
        wheel_case["profile_path"],
        name="out-noise-strict",
        baseline=wheel_case["wheel"],
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    unbudgeted = [item for item in receipt["findings"] if item["rule_id"] == "drift-unbudgeted"]
    assert unbudgeted and unbudgeted[0]["severity"] == "error"
    assert unbudgeted[0]["evidence"]["unbudgeted"] == ["T1"]
    assert "error_finding" in receipt["result"]["blocking_reasons"]


def test_accept_merges_duplicate_rule_ids_per_path(tmp_path, wheel_case):
    changed = make_wheel(
        Path(tmp_path) / "demo-meta-py3-none-any.whl", create_system=3, other_bits=0x20
    )
    _, _, out = inspect_wheel(tmp_path, changed, name="out-meta")
    profile = make_profile(
        wheel_case["required"],
        budget=["T7"],
        metadata=[
            {"fact": "zip.external_attr", "class": "T7"},
            {"fact": "zip.create_system", "class": "T7"},
        ],
    )
    profile_path = write_json(Path(tmp_path) / "profile-t7.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path,
        changed,
        out / ("%s.manifest.json" % DELIVERY),
        profile_path,
        name="out-meta-t7",
        baseline=wheel_case["wheel"],
    )
    assert rc == EXIT_OK
    assert receipt["status"] == "accepted"
    t7 = [item for item in receipt["findings"] if item["rule_id"] == "drift-t7"]
    assert len(t7) == len({item["finding_id"] for item in t7})
    assert all("merged_keys" in item["evidence"] for item in t7)
    assert any(
        item["evidence"]["merged_keys"] == ["zip.create_system", "zip.external_attr"] for item in t7
    )


def test_accept_budget_exceeded_is_incomplete(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"])
    profile["budget"]["max_entries"] = 1
    profile_path = write_json(Path(tmp_path) / "profile-tight.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-tight"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    assert "budget_exceeded" in receipt["result"]["incomplete_reasons"]
    assert all(item["status"] == "not_checked" for item in receipt["coverage"]["required_entries"])


# ── 缺必需条目 / incomplete / 身份 ──────────────────────────────────────────
def test_accept_missing_required_entry_rejected(tmp_path, wheel_case):
    profile = make_profile([("demo/nope.py", "0" * 64)])
    profile_path = write_json(Path(tmp_path) / "profile-missing.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-missing"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    assert receipt["result"]["blocking_reasons"] == ["required_entry_missing"]
    assert receipt["coverage"]["required_entries"][0]["status"] == "missing"
    finding = [item for item in receipt["findings"] if item["rule_id"] == "required-entry-missing"][0]
    assert finding["location"]["path"] == "demo/nope.py"
    assert finding["location"]["field"] == "path"


def test_accept_incomplete_manifest_incomplete_receipt(tmp_path):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl", extra={"../evil.py": b"x"})
    rc_inspect, manifest, out = inspect_wheel(tmp_path, wheel, name="out-incomplete")
    assert rc_inspect == EXIT_BLOCKED
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    profile_path = write_json(Path(tmp_path) / "profile.json", make_profile([("demo/core.py", shas["demo/core.py"])]))
    rc, receipt, _ = run_accept(
        tmp_path, wheel, out / ("%s.manifest.json" % DELIVERY), profile_path, name="out-incomplete-accept"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    assert receipt["status"] != "accepted"
    assert {"manifest_incomplete", "required_entry_unchecked", "required_auditor_unchecked"} <= set(
        receipt["result"]["incomplete_reasons"]
    )
    assert receipt["coverage"]["auditors"][0]["status"] == "not_checked"


def _tar_fixture(tmp_path):
    data = b"not a real tar, only identity bytes\n"
    artifact = Path(tmp_path) / "artifact.tar"
    artifact.write_bytes(data)
    digest = _sha(data)
    manifest = {
        "schema": contract.MANIFEST_SCHEMA,
        "delivery_id": DELIVERY,
        "real_artifact": True,
        "derived_from": {"source": "test", "build_command": "test", "wheel_filename": "artifact.tar"},
        "artifact": {"filename": "artifact.tar", "format": "tar", "size_bytes": len(data), "sha256": digest},
        "reader": {
            "id": "external-tar",
            "version": "0",
            "implementation": "none",
            "mode": "read-only",
            "artifact_sha256_before": digest,
            "artifact_sha256_after": digest,
            "artifact_unchanged": True,
        },
        "format_facts": {"tar.entry_count": 1},
        "coverage": {
            "status": "complete",
            "entries_total": 1,
            "entries_read": 1,
            "uncompressed_bytes_read": len(data),
            "unread_regions": [],
            "unsupported": [],
            "limits": {"max_entries": 100, "max_entry_bytes": 1024, "max_total_bytes": 4096},
        },
        "entries": [
            {
                "id": "tar:%s!/x" % digest,
                "path": "x",
                "kind": "file",
                "size_bytes": len(data),
                "sha256": digest,
                "facts": {"tar.mtime": "2026-01-01T00:00:00"},
            }
        ],
    }
    manifest_path = write_json(Path(tmp_path) / "manifest-tar.json", manifest)
    profile_path = write_json(Path(tmp_path) / "profile-tar.json", make_profile([("x", digest)], fmt="tar"))
    return artifact, manifest_path, profile_path


def test_accept_reader_missing_is_incomplete(tmp_path):
    artifact, manifest_path, profile_path = _tar_fixture(tmp_path)
    rc, receipt, _ = run_accept(tmp_path, artifact, manifest_path, profile_path, name="out-tar")
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    assert {"reader_missing", "required_auditor_missing_reader", "required_entry_unchecked"} <= set(
        receipt["result"]["incomplete_reasons"]
    )
    assert receipt["coverage"]["auditors"][0]["status"] == "missing_reader"


def test_accept_artifact_sha_mismatch_is_contract_breach(tmp_path, wheel_case):
    other = make_wheel(Path(tmp_path) / "other-py3-none-any.whl", extra={"demo/extra.py": b"X = 1\n"})
    rc, receipt, out = run_accept(
        tmp_path, other, wheel_case["manifest_path"], wheel_case["profile_path"], name="out-identity"
    )
    assert rc == EXIT_CONTRACT
    assert receipt is None
    assert not (out / ("%s.receipt.json" % DELIVERY)).exists()


def test_accept_stale_manifest_entry_is_contract_breach(tmp_path, wheel_case):
    stale = json.loads(json.dumps(wheel_case["manifest"]))
    stale["entries"][0]["sha256"] = "0" * 64
    stale_path = write_json(Path(tmp_path) / "manifest-stale.json", stale)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], stale_path, wheel_case["profile_path"], name="out-stale"
    )
    assert rc == EXIT_CONTRACT
    assert receipt is None


def test_accept_delivery_id_mismatch_is_contract_breach(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"], delivery="BP-R2-OTHER-002")
    profile_path = write_json(Path(tmp_path) / "profile-other.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-delivery"
    )
    assert rc == EXIT_CONTRACT
    assert receipt is None


def test_accept_format_mismatch_is_contract_breach(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"], fmt="tar")
    profile_path = write_json(Path(tmp_path) / "profile-fmt.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-fmt"
    )
    assert rc == EXIT_CONTRACT
    assert receipt is None


def test_accept_auditor_version_mismatch_incomplete(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"], version="2")
    profile_path = write_json(Path(tmp_path) / "profile-ver.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-ver"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    assert receipt["coverage"]["auditors"][0]["status"] == "missing_reader"
    assert "required_auditor_missing_reader" in receipt["result"]["incomplete_reasons"]


def test_accept_unknown_adapter_incomplete(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"], adapter="config-drift.config-files/1")
    profile_path = write_json(Path(tmp_path) / "profile-adapter.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-adapter"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"


def test_accept_unsupported_organ_incomplete(tmp_path, wheel_case):
    # R2.1c 起 `config-drift` 已接通（见 tests/test_r2_config_pack.py）；这里改用仍未接通的
    # 核心器官 `contract-drift`，保持原判据（未实现器官 -> missing_reader + incomplete）。
    profile = make_profile(
        wheel_case["required"], organ="contract-drift", adapter="contract-drift.schema-diff/1", checks=("contract-value",)
    )
    profile_path = write_json(Path(tmp_path) / "profile-organ.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-organ"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    auditor = receipt["coverage"]["auditors"][0]
    assert auditor["status"] == "missing_reader"
    assert any("未实现" in note for note in auditor["notes"])


def test_accept_unknown_required_check_incomplete(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"], checks=("drift-nope",))
    profile_path = write_json(Path(tmp_path) / "profile-checks.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-checks"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"


def test_accept_organ_failure_is_rejected(tmp_path, wheel_case, monkeypatch):
    def boom(subject, basis):
        raise ContractError("模拟器官执行失败")

    failing = Pack(
        slug="artifact-drift",
        version=DRIFT_PACK.version,
        summary="失败路径探针",
        input_fields=("left",),
        evaluate=boom,
    )
    monkeypatch.setattr(accept_mod, "DRIFT_PACK", failing)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"], name="out-fail"
    )
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    assert "required_auditor_failed" in receipt["result"]["blocking_reasons"]
    assert receipt["coverage"]["auditors"][0]["status"] == "failed"


def test_accept_optional_auditor_not_in_denominator(tmp_path, wheel_case):
    profile = make_profile(wheel_case["required"])
    profile["scope"]["optional_auditors"] = [{"organ": "media-trace", "version": "1", "required": False}]
    profile_path = write_json(Path(tmp_path) / "profile-optional.json", profile)
    rc, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], profile_path, name="out-optional"
    )
    assert rc == EXIT_OK
    optional = [item for item in receipt["coverage"]["auditors"] if not item["required"]]
    assert optional and optional[0]["status"] == "not_required"
    assert receipt["coverage"]["summary"]["required_auditor_total"] == 1


# ── 落盘边界 ────────────────────────────────────────────────────────────────
def test_stage_and_publish_failure_keeps_previous_final(tmp_path):
    out = Path(tmp_path) / "out"
    out.mkdir()
    final = out / ("%s.receipt.json" % DELIVERY)
    final.write_text('{"old": true}\n', encoding="utf-8")
    payload = {"schema": "new"}

    def reject(_payload):
        raise contract.ContractBreach("模拟校验失败")

    with pytest.raises(contract.ContractBreach):
        store.stage_and_publish(str(out), DELIVERY, "receipt", payload, validate=reject)
    assert final.read_text(encoding="utf-8") == '{"old": true}\n'
    staging = out / contract.STAGING_DIR / ("%s.receipt.json" % DELIVERY)
    assert staging.is_file()
    assert json.loads(staging.read_text(encoding="utf-8")) == payload


def test_stage_and_publish_replaces_final(tmp_path):
    out = Path(tmp_path) / "out"
    out.mkdir()
    final = out / ("%s.receipt.json" % DELIVERY)
    final.write_text('{"old": true}\n', encoding="utf-8")
    path = store.stage_and_publish(str(out), DELIVERY, "receipt", {"schema": "new"})
    assert Path(path) == final
    assert json.loads(final.read_text(encoding="utf-8")) == {"schema": "new"}
    assert list((out / contract.STAGING_DIR).iterdir()) == []


def test_output_dir_rejects_foreign_file(tmp_path):
    out = Path(tmp_path) / "out"
    out.mkdir()
    (out / "evil.txt").write_text("x", encoding="utf-8")
    with pytest.raises(contract.InputInvalid):
        store.check_output_dir(str(out))


def test_output_dir_rejects_foreign_subdir(tmp_path):
    out = Path(tmp_path) / "out"
    (out / "sub").mkdir(parents=True)
    with pytest.raises(contract.InputInvalid):
        store.check_output_dir(str(out))


# ── 12 个 R2.0 负例中与 manifest/profile/receipt 相关的运行期校验 ───────────
def test_manifest_negative_missing_artifact_sha_is_input_invalid(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    del broken["artifact"]["sha256"]
    with pytest.raises(contract.InputInvalid):
        contract.validate_manifest(broken)


def test_manifest_negative_entry_missing_sha_is_input_invalid(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    del broken["entries"][0]["sha256"]
    with pytest.raises(contract.InputInvalid):
        contract.validate_manifest(broken)


def test_manifest_negative_duplicate_entry_path(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    duplicate = broken["entries"][0]
    broken["entries"][1]["path"] = duplicate["path"]
    broken["entries"][1]["id"] = duplicate["id"]
    with pytest.raises(contract.ContractBreach):
        contract.validate_manifest(broken)


def test_manifest_negative_delivery_id_con(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    broken["delivery_id"] = "CON"
    with pytest.raises(contract.ContractBreach):
        contract.validate_manifest(broken)


def test_manifest_negative_complete_with_unread_region(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    broken["coverage"]["unread_regions"] = [{"kind": "read_error", "path": "demo/core.py"}]
    with pytest.raises(contract.ContractBreach):
        contract.validate_manifest(broken)


def test_manifest_negative_reader_hash_not_equal_artifact(wheel_case):
    broken = json.loads(json.dumps(wheel_case["manifest"]))
    broken["reader"]["artifact_sha256_after"] = "1" * 64
    with pytest.raises(contract.ContractBreach):
        contract.validate_manifest(broken)


def test_profile_negative_empty_required_auditors(wheel_case):
    broken = make_profile(wheel_case["required"])
    broken["scope"]["required_auditors"] = []
    with pytest.raises(contract.ContractBreach):
        contract.validate_profile(broken)


def test_profile_negative_unknown_policy_version(wheel_case):
    broken = make_profile(wheel_case["required"])
    broken["policy"]["version"] = "2"
    with pytest.raises(contract.ContractBreach):
        contract.validate_profile(broken)


def test_profile_negative_budget_missing_class(wheel_case):
    broken = make_profile(wheel_case["required"], metadata=[{"fact": "zip.mtime", "class": "T1"}])
    with pytest.raises(contract.ContractBreach):
        contract.validate_profile(broken)


def test_profile_negative_budget_contains_t12(wheel_case):
    broken = make_profile(wheel_case["required"], budget=["T12"])
    with pytest.raises(contract.ContractBreach):
        contract.validate_profile(broken)


def test_profile_negative_delivery_id_con(wheel_case):
    broken = make_profile(wheel_case["required"])
    broken["delivery_id"] = "CON.txt"
    with pytest.raises(contract.ContractBreach):
        contract.validate_profile(broken)


def _valid_receipt(tmp_path, wheel_case):
    _, receipt, _ = run_accept(
        tmp_path, wheel_case["wheel"], wheel_case["manifest_path"], wheel_case["profile_path"]
    )
    assert receipt["status"] == "accepted"
    return json.loads(json.dumps(receipt))


def test_receipt_negative_accepted_with_incomplete_coverage(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["coverage"]["summary"]["status"] = "incomplete"
    with pytest.raises(contract.ContractBreach):
        contract.seal_receipt(broken)


def test_receipt_negative_accepted_with_error_finding(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["findings"].append(
        {
            "finding_id": "artifact-drift:drift-t12@demo/core.py",
            "organ": "artifact-drift",
            "rule_id": "drift-t12",
            "severity": "error",
            "blocking": True,
            "location": {"path": "demo/core.py", "field": "content"},
            "evidence": {},
        }
    )
    with pytest.raises(contract.ContractBreach):
        contract.seal_receipt(broken)


def test_receipt_negative_status_final(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["status"] = "final"
    with pytest.raises(contract.ContractBreach):
        contract.validate_receipt(broken)


def test_receipt_negative_exit_code_five(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["exit_code"] = 5
    with pytest.raises(contract.ContractBreach):
        contract.validate_receipt(broken)


def test_receipt_negative_digest_mismatch(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["findings"][0]["evidence"]["residue_bytes"] = 9
    with pytest.raises(contract.ContractBreach):
        contract.validate_receipt(broken)


def test_receipt_negative_accepted_but_summary_not_checked(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["coverage"]["required_entries"][0]["status"] = "not_checked"
    broken["coverage"]["required_entries"][0]["observed_sha256"] = None
    broken["coverage"]["summary"]["required_entry_checked"] = 1
    with pytest.raises(contract.ContractBreach):
        contract.seal_receipt(broken)


def test_receipt_negative_error_not_blocking(tmp_path, wheel_case):
    broken = _valid_receipt(tmp_path, wheel_case)
    broken["findings"][0]["severity"] = "error"
    broken["findings"][0]["blocking"] = False
    broken["result"]["error_count"] = 1
    broken["result"]["info_count"] = 0
    with pytest.raises(contract.ContractBreach):
        contract.seal_receipt(broken)


# ── 与 docs/schemas 的机械对账（形状真值仍在 schema 文件里）─────────────────
def _schema(name):
    with (SCHEMA_DIR / name).open("r", encoding="utf-8") as handle:
        return json.load(handle)


def test_contract_constants_match_schemas():
    manifest = _schema("artifact-manifest.schema.json")
    profile = _schema("acceptance-profile.schema.json")
    receipt = _schema("acceptance-receipt.schema.json")

    assert contract.MANIFEST_SCHEMA == manifest["properties"]["schema"]["const"]
    assert contract.PROFILE_SCHEMA == profile["properties"]["schema"]["const"]
    assert contract.RECEIPT_SCHEMA == receipt["properties"]["schema"]["const"]
    assert list(contract.MANIFEST_REQUIRED) == manifest["required"]
    assert list(contract.PROFILE_REQUIRED) == profile["required"]
    assert list(contract.RECEIPT_REQUIRED) == receipt["required"]
    for document in (manifest, profile, receipt):
        assert contract.DELIVERY_ID_RE.pattern == document["definitions"]["delivery_id"]["pattern"]
        assert contract.SHA256_RE.pattern == document["definitions"]["sha256"]["pattern"]
        assert contract.ENTRY_PATH_RE.pattern == document["definitions"]["entry_path"]["pattern"]
    assert list(contract.FORMATS) == manifest["properties"]["artifact"]["properties"]["format"]["enum"]
    assert list(contract.FORMATS) == profile["properties"]["scope"]["properties"]["artifact_format"]["enum"]
    assert list(contract.MANIFEST_STATUSES) == manifest["properties"]["coverage"]["properties"]["status"]["enum"]
    assert list(contract.ENTRY_KINDS) == manifest["properties"]["entries"]["items"]["properties"]["kind"]["enum"]
    assert contract.ENTRY_ID_RE.pattern == manifest["properties"]["entries"]["items"]["properties"]["id"]["pattern"]
    assert list(contract.METADATA_FACT_KEYS) == (
        profile["properties"]["allowances"]["properties"]["metadata_facts"]["items"]["properties"]["fact"]["enum"]
    )
    assert list(contract.METADATA_CLASSES) == (
        profile["properties"]["allowances"]["properties"]["metadata_facts"]["items"]["properties"]["class"]["enum"]
    )
    assert list(contract.METADATA_CLASSES) == profile["properties"]["allowances"]["properties"]["budget"]["items"]["enum"]
    assert list(contract.STATUSES) == receipt["properties"]["status"]["enum"]
    assert list(contract.SIDES) == receipt["properties"]["party"]["properties"]["side"]["enum"]
    assert list(contract.AGREEMENTS) == receipt["properties"]["comparison"]["properties"]["agreement"]["enum"]
    assert list(contract.SEVERITIES) == receipt["properties"]["findings"]["items"]["properties"]["severity"]["enum"]
    assert list(contract.ENTRY_STATUSES) == (
        receipt["properties"]["coverage"]["properties"]["required_entries"]["items"]["properties"]["status"]["enum"]
    )
    assert list(contract.AUDITOR_STATUSES) == (
        receipt["properties"]["coverage"]["properties"]["auditors"]["items"]["properties"]["status"]["enum"]
    )
    assert sorted(contract.BLOCKING_REASONS) == sorted(
        receipt["properties"]["result"]["properties"]["blocking_reasons"]["items"]["enum"]
    )
    assert sorted(contract.INCOMPLETE_REASONS) == sorted(
        receipt["properties"]["result"]["properties"]["incomplete_reasons"]["items"]["enum"]
    )
    assert list(contract.DIVERGENCE_KINDS) == receipt["definitions"]["divergence"]["properties"]["kind"]["enum"]


# ── CLI 面 ──────────────────────────────────────────────────────────────────
def test_pack_help_lists_subcommands(capsys):
    with pytest.raises(SystemExit) as excinfo:
        cli.main(["pack", "--help"])
    assert excinfo.value.code == 0
    output = capsys.readouterr().out
    assert "inspect" in output and "accept" in output


def test_pack_without_subcommand_is_input_error(capsys):
    assert cli.main(["pack"]) == EXIT_INPUT
    assert "byteproof pack" in capsys.readouterr().err


def test_inspect_json_output_is_manifest(tmp_path, capsys):
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    rc = cli.main(
        [
            "pack",
            "inspect",
            "--artifact",
            str(wheel),
            "--delivery-id",
            DELIVERY,
            "--out",
            str(Path(tmp_path) / "out"),
            "--json",
        ]
    )
    payload = json.loads(capsys.readouterr().out)
    assert rc == EXIT_OK
    assert payload["schema"] == contract.MANIFEST_SCHEMA
    assert payload["coverage"]["status"] == "complete"


def test_accept_missing_profile_file_is_input_error(tmp_path, wheel_case):
    rc = cli.main(
        [
            "pack",
            "accept",
            "--artifact",
            str(wheel_case["wheel"]),
            "--manifest",
            str(wheel_case["manifest_path"]),
            "--profile",
            str(Path(tmp_path) / "nope.json"),
            "--out",
            str(Path(tmp_path) / "out"),
        ]
    )
    assert rc == EXIT_INPUT


def test_accept_invalid_json_is_input_error(tmp_path, wheel_case):
    bad = Path(tmp_path) / "bad.json"
    bad.write_text("{not json", encoding="utf-8")
    rc = cli.main(
        [
            "pack",
            "accept",
            "--artifact",
            str(wheel_case["wheel"]),
            "--manifest",
            str(bad),
            "--profile",
            str(wheel_case["profile_path"]),
            "--out",
            str(Path(tmp_path) / "out"),
        ]
    )
    assert rc == EXIT_INPUT