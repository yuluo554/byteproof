"""R2.1b ``receipt verify`` 的判定面测试（第二侧重读重跑 + 第一处分歧）。

覆盖六类判据：

1. **正例闭包**：inspect → accept → verify，``comparison=match``、``first_divergence=null``、
   rc0；verify 与 ``docs/schemas/receipt-verify.schema.json`` 对得上（本文件自带一个只实现
   该 schema 用到的关键字的极小校验器，不引第三方依赖）。
2. **不信任回执**：被核回执的 status/coverage/findings/result/digest 被改（含改得自洽的
   伪回执）→ mismatch rc1，第一处分歧落在对应小节；``recompute`` 的数值仍来自本轮重读。
   被核回执的 ``party`` / ``comparison`` 改掉不影响判定（对照范围不含它们）。
3. **工件与输入**：工件改字节 → 第一处分歧就是整件 sha（序号 0）；改 manifest / profile →
   落在 ⑥ / ② / ③；manifest 只改来源标签时 ``manifest_match`` 仍为真，但文件摘要对不上。
4. **incomplete**：必需器官缺读取器、容器覆盖不完整、budget 超限 → ``comparison=incomplete``
   且 rc1，不得 match。
5. **schema/语义拒绝**：``trusted_receipt_numbers`` / ``trusted_receipt_results`` 为真、
   ``exit_code=5``、``integrity.scope=correctness`` 等 → 契约违约（3），schema 与运行期
   校验双拒。
6. **不发布**：``invalid_input`` / ``contract_breach`` 只把诊断片段留在 ``.staging/``，
   不覆盖上一次最终 verify；输入缺失/JSON 非法 → 2。

真实容器：wheel 由 ``zipfile`` + 手写 ``RECORD`` 构造，条目 hash 从字节重算，不是预解析 JSON。
"""

from __future__ import annotations

import base64
import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "src"
if str(SRC) not in sys.path:
    sys.path.insert(0, str(SRC))

from byteproof import cli  # noqa: E402
from byteproof.core.ledger import EXIT_BLOCKED, EXIT_CONTRACT, EXIT_INPUT, EXIT_OK  # noqa: E402
from byteproof.pack import accept as accept_mod  # noqa: E402
from byteproof.pack import contract, reader, store  # noqa: E402
from byteproof.pack import verify as verify_mod  # noqa: E402

DELIVERY = "BP-R2-VERIFY-001"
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


def make_wheel(path, files=None, *, mtime=DEFAULT_MTIME, extra=None, broken_record=None):
    path = Path(path)
    payload = dict(files or BASE_FILES)
    payload.update(extra or {})
    record_path = "%s/RECORD" % DIST
    payload[record_path] = _record_text(payload, record_path, broken_record).encode()
    with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
        for name in sorted(payload):
            info = zipfile.ZipInfo(name, date_time=mtime)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 0
            info.external_attr = 0o644 << 16
            archive.writestr(info, payload[name])
    return path


def read_json(path):
    with Path(path).open("r", encoding="utf-8") as handle:
        return json.load(handle)


def write_json(path, payload):
    with Path(path).open("w", encoding="utf-8") as handle:
        json.dump(payload, handle, ensure_ascii=False, indent=2)
    return Path(path)


def make_profile(required, *, fmt="wheel", organ="artifact-drift", version="1",
                 checks=("drift-t12",), delivery=DELIVERY, budget=None):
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
                    "input_adapter": "artifact-drift.container-facts/1",
                    "required_checks": list(checks),
                }
            ],
        },
        "allowances": {
            "metadata_facts": [{"fact": "zip.mtime", "class": "T1"}],
            "budget": ["T1"],
            "content_hash_change": "never",
            "unknown_entries": "block",
            "unknown_facts": "block",
        },
        "coverage_policy": {
            "required_manifest_coverage": "complete",
            "missing_reader": "incomplete",
            "missing_required_entry": "rejected",
        },
        "budget": budget or {"max_entries": 10000, "max_entry_bytes": 33554432, "max_total_bytes": 134217728},
    }


def run_inspect(tmp_path, wheel, name="out", delivery=DELIVERY):
    out = Path(tmp_path) / name
    out.mkdir(parents=True, exist_ok=True)
    rc = cli.main(
        [
            "pack", "inspect",
            "--artifact", str(wheel),
            "--delivery-id", delivery,
            "--out", str(out),
            "--source-label", "test fixture",
            "--build-command", "zipfile 构造",
        ]
    )
    path = out / ("%s.manifest.json" % delivery)
    return rc, (read_json(path) if path.is_file() else None), out


def run_accept(tmp_path, artifact, manifest_path, profile_path, name="out", party="sender"):
    out = Path(tmp_path) / name
    out.mkdir(parents=True, exist_ok=True)
    rc = cli.main(
        [
            "pack", "accept",
            "--artifact", str(artifact),
            "--manifest", str(manifest_path),
            "--profile", str(profile_path),
            "--out", str(out),
            "--party", party,
        ]
    )
    path = out / ("%s.receipt.json" % DELIVERY)
    return rc, (read_json(path) if path.is_file() else None), out


def run_verify(tmp_path, artifact, manifest_path, profile_path, receipt_path, name="out", extra=()):
    out = Path(tmp_path) / name
    out.mkdir(parents=True, exist_ok=True)
    argv = [
        "receipt", "verify",
        "--artifact", str(artifact),
        "--manifest", str(manifest_path),
        "--profile", str(profile_path),
        "--receipt", str(receipt_path),
        "--out", str(out),
    ] + list(extra)
    rc = cli.main(argv)
    path = out / ("%s.verify.json" % DELIVERY)
    return rc, (read_json(path) if path.is_file() else None), out


def reseal(receipt):
    """伪回执也要"看起来合法"：重算摘要（范围不含 party/comparison，与契约一致）。"""
    receipt["receipt_digest"] = contract.receipt_digest(receipt)
    contract.validate_receipt(receipt)
    return receipt


@pytest.fixture
def case(tmp_path):
    """原始 wheel + manifest + profile + 可发布回执（正例链路的最小闭环）。"""
    wheel = make_wheel(Path(tmp_path) / "demo-1.0-py3-none-any.whl")
    rc, manifest, out = run_inspect(tmp_path, wheel)
    assert rc == EXIT_OK
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    required = [("demo/__init__.py", shas["demo/__init__.py"]), ("demo/core.py", shas["demo/core.py"])]
    profile_path = write_json(Path(tmp_path) / "profile.json", make_profile(required))
    manifest_path = out / ("%s.manifest.json" % DELIVERY)
    rc, receipt, out = run_accept(tmp_path, wheel, manifest_path, profile_path)
    assert rc == EXIT_OK and receipt["status"] == "accepted"
    receipt_path = out / ("%s.receipt.json" % DELIVERY)
    return {
        "root": Path(tmp_path),
        "wheel": wheel,
        "manifest": manifest,
        "manifest_path": manifest_path,
        "profile_path": profile_path,
        "receipt": receipt,
        "receipt_path": receipt_path,
        "shas": shas,
        "required": required,
        "out": out,
    }


def _broken_receipt(case, tmp_path, mutate, name="forged.receipt.json"):
    """复制正例回执 -> 施加伪造成分 -> 重算摘要（保持对象合法）。"""
    forged = json.loads(json.dumps(case["receipt"]))
    mutate(forged)
    reseal(forged)
    return write_json(Path(tmp_path) / name, forged)


# ── 极小 schema 校验器（只实现四份 R2 schema 用到的关键字）───────────────────
def schema_errors(value, schema, root=None, where="verify"):
    errors = []
    _schema_check(value, schema, root if root is not None else schema, where, errors)
    return errors


def _type_ok(value, name: str) -> bool:
    if name == "object":
        return isinstance(value, dict)
    if name == "array":
        return isinstance(value, list)
    if name == "string":
        return isinstance(value, str)
    if name == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if name == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if name == "boolean":
        return isinstance(value, bool)
    if name == "null":
        return value is None
    raise AssertionError("schema 用了未支持的类型：%r" % (name,))


def _branch_errors(value, spec, root) -> bool:
    """True = 该分支不通过（用于 anyOf 的"任一项"与 if 的条件判定）。"""
    scratch = []
    _schema_check(value, spec, root, "branch", scratch)
    return bool(scratch)


def _schema_check(value, spec, root, where, errors):
    if "$ref" in spec:
        target = root
        for part in spec["$ref"][2:].split("/"):
            target = target[part]
        _schema_check(value, target, root, where, errors)
        return
    if "const" in spec and value != spec["const"]:
        errors.append("%s 必须是常量 %r（实际 %r）" % (where, spec["const"], value))
    if "enum" in spec and value not in spec["enum"]:
        errors.append("%s 不在 enum %r（实际 %r）" % (where, spec["enum"], value))
    if "type" in spec:
        names = spec["type"] if isinstance(spec["type"], list) else [spec["type"]]
        if not any(_type_ok(value, name) for name in names):
            errors.append("%s 类型必须是 %r（实际 %r）" % (where, names, type(value).__name__))
            return
    if isinstance(value, str):
        if len(value) < spec.get("minLength", 0):
            errors.append("%s 短于 minLength=%d" % (where, spec["minLength"]))
        if "maxLength" in spec and len(value) > spec["maxLength"]:
            errors.append("%s 长于 maxLength=%d（实际 %d）" % (where, spec["maxLength"], len(value)))
        if "pattern" in spec and re.search(spec["pattern"], value) is None:
            errors.append("%s 不匹配 pattern %r" % (where, spec["pattern"]))
    if isinstance(value, int) and not isinstance(value, bool):
        if "minimum" in spec and value < spec["minimum"]:
            errors.append("%s 小于 minimum=%d" % (where, spec["minimum"]))
    if isinstance(value, dict):
        for key in spec.get("required", []):
            if key not in value:
                errors.append("%s 缺必填键 %s" % (where, key))
        properties = spec.get("properties") or {}
        if spec.get("additionalProperties") is False:
            for key in sorted(set(value) - set(properties)):
                errors.append("%s 含未声明键 %s" % (where, key))
        for key, sub in properties.items():
            if key in value:
                _schema_check(value[key], sub, root, "%s.%s" % (where, key), errors)
    if isinstance(value, list) and "items" in spec:
        for index, item in enumerate(value):
            _schema_check(item, spec["items"], root, "%s[%d]" % (where, index), errors)
    for sub in spec.get("anyOf", []):
        if all(_branch_errors(value, sub, root) for sub in spec["anyOf"]):
            errors.append("%s 不满足 anyOf 的任一项" % where)
    for sub in spec.get("allOf", []):
        if "if" in sub:
            if not _branch_errors(value, sub["if"], root) and "then" in sub:
                _schema_check(value, sub["then"], root, where, errors)
            continue
        _schema_check(value, sub, root, where, errors)
    if "not" in spec:
        if not _branch_errors(value, spec["not"], root):
            errors.append("%s 命中 not 禁止项" % where)


def verify_schema():
    return read_json(SCHEMA_DIR / "receipt-verify.schema.json")


# ── 正例 ───────────────────────────────────────────────────────────────────
def test_verify_positive_match(tmp_path, case):
    rc, verify, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"]
    )
    assert rc == EXIT_OK
    assert verify["schema"] == contract.VERIFY_SCHEMA
    assert verify["delivery_id"] == DELIVERY
    assert verify["comparison"] == {"status": "match", "first_divergence": None, "mismatch_count": 0}
    assert verify["recompute"]["first_divergence"] is None
    assert verify["exit_code"] == 0
    assert verify["verifier"] == {"party_id": "verifier", "tool": verify["verifier"]["tool"]}
    assert verify["integrity"] == {
        "scope": "artifact_and_inputs",
        "artifact_sha256_recheck": True,
        "profile_sha256_recheck": True,
        "manifest_sha256_recheck": True,
    }
    assert verify["artifact"]["sha256"] == reader.file_sha256(str(case["wheel"]))
    assert verify["artifact"]["format"] == "wheel"
    assert verify["profile_ref"]["sha256"] == reader.file_sha256(str(case["profile_path"]))
    assert verify["receipt_ref"]["sha256"] == reader.file_sha256(str(case["receipt_path"]))
    assert verify["receipt_ref"]["status"] == "accepted"
    assert verify["receipt_ref"]["receipt_digest"] == case["receipt"]["receipt_digest"]
    reread = verify["reread"]
    assert reread["artifact_sha256_before"] == reread["artifact_sha256_after"] == case["manifest"]["artifact"]["sha256"]
    assert reread["artifact_unchanged"] is True
    assert reread["entries_total"] == reread["entries_read"] == case["manifest"]["coverage"]["entries_total"] == 4
    assert reread["manifest_match"] is True
    assert reread["claimed_manifest_sha256"] == reader.file_sha256(str(case["manifest_path"]))
    assert reread["recomputed_manifest_sha256"] == reread["claimed_manifest_sha256"]
    recompute = verify["recompute"]
    assert recompute["performed"] is True
    assert recompute["trusted_receipt_numbers"] is False
    assert recompute["trusted_receipt_results"] is False
    assert recompute["source"] == "artifact+profile"
    assert recompute["status"] == "accepted"
    assert recompute["coverage_summary"] == case["receipt"]["coverage"]["summary"]
    assert recompute["finding_counts"] == {
        "error": 0,
        "warn": 0,
        "info": case["receipt"]["result"]["info_count"],
        "blocking": 0,
    }
    assert (out / ("%s.verify.json" % DELIVERY)).is_file()
    assert list((out / contract.STAGING_DIR).iterdir()) == []


def test_verify_json_matches_receipt_verify_schema(tmp_path, case):
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"]
    )
    assert rc == EXIT_OK
    assert schema_errors(verify, verify_schema()) == []


def test_verify_is_deterministic(tmp_path, case):
    _, _, out_a = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-a"
    )
    _, _, out_b = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-b"
    )
    name = "%s.verify.json" % DELIVERY
    assert (out_a / name).read_bytes() == (out_b / name).read_bytes()


def test_verify_leaves_inputs_and_artifact_untouched(tmp_path, case):
    before = {
        "artifact": reader.file_sha256(str(case["wheel"])),
        "manifest": case["manifest_path"].read_bytes(),
        "profile": case["profile_path"].read_bytes(),
        "receipt": case["receipt_path"].read_bytes(),
    }
    run_verify(tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"])
    assert reader.file_sha256(str(case["wheel"])) == before["artifact"]
    assert case["manifest_path"].read_bytes() == before["manifest"]
    assert case["profile_path"].read_bytes() == before["profile"]
    assert case["receipt_path"].read_bytes() == before["receipt"]


def test_verify_cli_text_and_json_output(tmp_path, case, capsys):
    rc, _, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], extra=["--json"]
    )
    payload = json.loads(capsys.readouterr().out)
    assert rc == EXIT_OK
    assert payload["comparison"]["status"] == "match"

    rc = cli.main(
        [
            "receipt", "verify",
            "--artifact", str(case["wheel"]),
            "--manifest", str(case["manifest_path"]),
            "--profile", str(case["profile_path"]),
            "--receipt", str(case["receipt_path"]),
            "--out", str(Path(tmp_path) / "text-out"),
        ]
    )
    text = capsys.readouterr().out
    assert rc == EXIT_OK
    assert "compare  match exit=0 mismatches=0" in text
    assert "manifest claimed=" in text and "match=true" in text


def test_verify_honours_party_id(tmp_path, case):
    rc, verify, _ = run_verify(
        tmp_path,
        case["wheel"],
        case["manifest_path"],
        case["profile_path"],
        case["receipt_path"],
        extra=["--party-id", "审计方-B"],
    )
    assert rc == EXIT_OK
    assert verify["verifier"]["party_id"] == "审计方-B"
    assert verify["verifier"]["tool"].startswith("byteproof ")


def test_verify_accepts_receiver_side_receipt(tmp_path, case):
    rc, receipt, _ = run_accept(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], name="out-receiver", party="receiver"
    )
    assert rc == EXIT_OK and receipt["party"]["side"] == "receiver"
    receipt_path = Path(tmp_path) / "out-receiver" / ("%s.receipt.json" % DELIVERY)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], receipt_path, name="out-verify"
    )
    assert rc == EXIT_OK
    assert verify["comparison"]["status"] == "match"


def test_verify_does_not_judge_by_party_or_comparison(tmp_path, case):
    """把 party / parties / comparison 全改成另一套，摘要范围不含它们 -> 仍 match。"""

    def mutate(receipt):
        receipt["parties"]["receiver"] = {"party_id": "另一端", "tool": "another-tool 9"}
        receipt["party"] = {"side": "receiver", "party_id": "另一端", "tool": "another-tool 9"}
        receipt["comparison"] = {
            "counterpart": {"side": "sender", "receipt_digest": receipt["receipt_digest"], "status": "accepted"},
            "agreement": "same",
            "first_divergence": None,
        }

    forged_path = _broken_receipt(case, tmp_path, mutate, name="other-party.receipt.json")
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-other-party"
    )
    assert rc == EXIT_OK
    assert verify["comparison"]["status"] == "match"
    assert verify["comparison"]["first_divergence"] is None
    assert verify["receipt_ref"]["receipt_digest"] == case["receipt"]["receipt_digest"]


# ── 不信任回执：伪回执 -> mismatch，第一处分歧落在对应小节 ──────────────────
def _forge_entry_hash(receipt):
    row = receipt["coverage"]["required_entries"][0]
    row["observed_sha256"] = "a" * 64
    row["status"] = "hash_mismatch"
    receipt["coverage"]["summary"]["required_entry_checked"] -= 1
    receipt["findings"].append(
        {
            "finding_id": "acceptance:required-entry-hash-mismatch@%s" % row["path"],
            "organ": "acceptance",
            "rule_id": "required-entry-hash-mismatch",
            "severity": "error",
            "blocking": True,
            "location": {"path": row["path"], "field": "sha256"},
            "evidence": {"expected_sha256": row["expected_sha256"], "observed_sha256": row["observed_sha256"]},
        }
    )
    receipt["findings"].sort(key=lambda item: item["finding_id"])
    receipt["result"]["error_count"] = 1
    receipt["result"]["blocking_count"] = 1
    receipt["result"]["blocking_reasons"] = ["required_entry_hash_mismatch"]
    receipt["result"]["summary"] = "伪造：声称必需条目 hash 不符"
    receipt["status"] = "rejected"
    receipt["exit_code"] = 1


def _forge_finding(receipt):
    """把唯一的 info 缺陷升级成 warn（计数同步）—— 只动 findings 面。"""
    receipt["findings"][0]["severity"] = "warn"
    receipt["result"]["warn_count"] = 1
    receipt["result"]["info_count"] = 0
    receipt["result"]["summary"] = "伪造：把 info 缺陷升成 warn"


def _forge_reasons(receipt):
    receipt["status"] = "incomplete"
    receipt["exit_code"] = 1
    receipt["result"]["incomplete_reasons"] = ["budget_exceeded"]
    receipt["result"]["summary"] = "伪造：声称预算超限未读完"


def _forge_status(receipt):
    receipt["status"] = "rejected"
    receipt["exit_code"] = 1
    receipt["result"]["blocking_reasons"] = ["required_entry_missing"]
    receipt["result"]["summary"] = "伪造：声称必需条目缺失"


def _forge_auditor(receipt):
    auditor = receipt["coverage"]["auditors"][0]
    auditor["status"] = "not_checked"
    auditor["records"] = 0
    auditor["notes"] = ["伪造：器官未执行"]
    receipt["coverage"]["summary"]["required_auditor_checked"] = 0
    receipt["coverage"]["summary"]["status"] = "incomplete"
    receipt["status"] = "incomplete"
    receipt["exit_code"] = 1
    receipt["result"]["incomplete_reasons"] = ["required_auditor_unchecked"]
    receipt["result"]["summary"] = "伪造：必需器官未执行"


def _forge_manifest_status(receipt):
    receipt["coverage"]["manifest_status"] = "incomplete"
    receipt["identity"]["manifest"]["status"] = "incomplete"
    receipt["coverage"]["summary"]["status"] = "incomplete"
    receipt["status"] = "incomplete"
    receipt["exit_code"] = 1
    receipt["result"]["incomplete_reasons"] = ["manifest_incomplete"]
    receipt["result"]["summary"] = "伪造：manifest 覆盖不完整"


def _forge_digest_only(receipt):
    receipt["receipt_digest"] = "0" * 64


FORGERIES = [
    ("entry_hash", _forge_entry_hash, "entry_hash", "coverage.required_entries.observed_sha256"),
    ("finding", _forge_finding, "finding", "findings.severity"),
    ("result_reasons", _forge_reasons, "field", "result.incomplete_reasons"),
    ("status", _forge_status, "field", "result.blocking_reasons"),
    ("auditor", _forge_auditor, "coverage", "coverage.auditors.status"),
    ("manifest_status", _forge_manifest_status, "coverage", "coverage.manifest_status"),
]


@pytest.mark.parametrize("label,mutate,kind,field", FORGERIES, ids=[item[0] for item in FORGERIES])
def test_verify_forged_receipt_is_mismatch(tmp_path, case, label, mutate, kind, field):
    forged = json.loads(json.dumps(case["receipt"]))
    mutate(forged)
    forged_path = write_json(Path(tmp_path) / ("%s.receipt.json" % label), forged)
    rc, verify, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-%s" % label
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] in ("mismatch", "incomplete")
    first = verify["comparison"]["first_divergence"]
    assert first is not None
    assert first["kind"] == kind
    assert first["field"] == field
    assert first["sequence"] >= 0
    assert verify["comparison"]["mismatch_count"] >= 1
    assert (out / ("%s.verify.json" % DELIVERY)).is_file()


def test_verify_forged_counts_without_findings_is_contract_breach(tmp_path, case):
    """只改计数不加缺陷 -> 回执自相矛盾 -> 3（不放宽 schema）。"""

    def mutate(receipt):
        receipt["result"]["error_count"] = 1

    forged = json.loads(json.dumps(case["receipt"]))
    mutate(forged)
    with pytest.raises(contract.ContractBreach):
        contract.validate_receipt(forged)
    forged_path = write_json(Path(tmp_path) / "counts.receipt.json", forged)
    rc, verify, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-counts"
    )
    assert rc == EXIT_CONTRACT
    assert verify is None
    diagnostic = out / contract.STAGING_DIR / ("%s.verify.json" % DELIVERY)
    assert diagnostic.is_file()
    staged = read_json(diagnostic)
    assert staged[verify_mod.DIAGNOSTIC_KEY] is True
    assert staged["comparison"]["status"] == "contract_breach"
    assert staged["exit_code"] == 3


def test_verify_extra_finding_row_reported_at_findings_axis(tmp_path, case):
    """多出一条伪造 finding（计数同步）：第四轴逐项比对时按行定位。"""

    def mutate(receipt):
        receipt["findings"].append(
            {
                "finding_id": "artifact-drift:drift-t12@demo/core.py",
                "organ": "artifact-drift",
                "rule_id": "drift-t12",
                "severity": "warn",
                "blocking": False,
                "location": {"path": "demo/core.py", "field": "zip.mtime"},
                "evidence": {"claimed": "x", "observed": "y"},
            }
        )
        receipt["findings"].sort(key=lambda item: item["finding_id"])
        receipt["result"]["warn_count"] = 1
        receipt["result"]["summary"] = "伪造：多出一条 warn 缺陷"

    forged_path = _broken_receipt(case, tmp_path, mutate, name="extra-finding.receipt.json")
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-extra-finding"
    )
    assert rc == EXIT_BLOCKED
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "finding"
    assert first["field"] == "findings"
    assert first["right_value"] is None
    assert verify["comparison"]["mismatch_count"] >= 2


def test_verify_digest_only_tamper_is_mismatch(tmp_path, case):
    """摘要与内容不自洽：定位到 receipt_digest（第七轴），仍是正式结论 rc1。"""
    forged = json.loads(json.dumps(case["receipt"]))
    _forge_digest_only(forged)
    forged_path = write_json(Path(tmp_path) / "digest.receipt.json", forged)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-digest"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "mismatch"
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "field"
    assert first["field"] == "receipt_digest"
    assert first["left_value"] == "0" * 64
    assert first["right_value"] == case["receipt"]["receipt_digest"]
    assert verify["comparison"]["mismatch_count"] == 2


def test_verify_content_edit_with_stale_digest_reports_content_first(tmp_path, case):
    """改了内容（证据）没改摘要：第一处分歧仍是内容那一槽（摘要槽排在第七轴）。"""
    forged = json.loads(json.dumps(case["receipt"]))
    forged["findings"][0]["evidence"]["message"] = "伪造：改写证据文本"
    forged_path = write_json(Path(tmp_path) / "stale.receipt.json", forged)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-stale"
    )
    assert rc == EXIT_BLOCKED
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "finding"
    assert first["field"] == "findings.evidence"
    assert verify["comparison"]["mismatch_count"] >= 2


# ── 不信任回执：recompute 数值来自本轮重读 ──────────────────────────────────
def test_verify_recompute_uses_reread_not_receipt_numbers(tmp_path, case, monkeypatch):
    seen = []
    real_accept_core = accept_mod.accept_core

    def spy(**kwargs):
        seen.append(kwargs["reading"])
        return real_accept_core(**kwargs)

    monkeypatch.setattr(verify_mod, "accept_core", spy)
    forged = json.loads(json.dumps(case["receipt"]))
    forged["coverage"]["required_entries"][0]["observed_sha256"] = "b" * 64
    forged["coverage"]["required_entries"][0]["status"] = "hash_mismatch"
    forged["coverage"]["summary"]["required_entry_checked"] = 1
    forged["findings"].append(
        {
            "finding_id": "acceptance:required-entry-hash-mismatch@demo/__init__.py",
            "organ": "acceptance",
            "rule_id": "required-entry-hash-mismatch",
            "severity": "error",
            "blocking": True,
            "location": {"path": demo_path(), "field": "sha256"},
            "evidence": {"expected_sha256": "c" * 64, "observed_sha256": "b" * 64},
        }
    )
    forged["findings"].sort(key=lambda item: item["finding_id"])
    forged["result"]["error_count"] = 1
    forged["result"]["blocking_count"] = 1
    forged["result"]["blocking_reasons"] = ["required_entry_hash_mismatch"]
    forged["result"]["summary"] = "伪造：声称条目 hash 不符"
    forged["status"] = "rejected"
    forged["exit_code"] = 1
    forged_path = write_json(Path(tmp_path) / "tampered.receipt.json", forged)

    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-reread"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "mismatch"
    assert verify["recompute"]["status"] == "accepted"
    assert verify["recompute"]["coverage_summary"]["required_entry_checked"] == 2
    assert verify["recompute"]["coverage_summary"]["status"] == "complete"
    assert verify["recompute"]["finding_counts"]["error"] == 0
    assert verify["receipt_ref"]["status"] == "rejected"
    assert seen and seen[0]["sha256"] == reader.file_sha256(str(case["wheel"]))
    assert seen[0]["entries_total"] == 4


def demo_path() -> str:
    return "demo/__init__.py"


def test_verify_reads_the_artifact_twice(tmp_path, case, monkeypatch):
    """一次按 manifest 声明的 limits 重建身份，一次按 profile budget 重算。"""
    calls = []
    real_read = reader.read_entries

    def spy(path, limits=None):
        calls.append(dict(limits or {}))
        return real_read(path, limits=limits)

    monkeypatch.setattr(verify_mod.reader, "read_entries", spy)
    rc, _, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-twice"
    )
    assert rc == EXIT_OK
    assert len(calls) == 2
    assert calls[0] == case["manifest"]["coverage"]["limits"]
    assert calls[1] == json.loads(case["profile_path"].read_text(encoding="utf-8"))["budget"]


# ── 工件改字节 ─────────────────────────────────────────────────────────────
def test_verify_changed_artifact_bytes_first_divergence_is_sha(tmp_path, case):
    make_wheel(case["wheel"], files={**BASE_FILES, "demo/core.py": b"def run():\n    return 2\n"})
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-changed"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "mismatch"
    first = verify["comparison"]["first_divergence"]
    assert first["sequence"] == 0
    assert first["kind"] == "artifact_sha256"
    assert first["field"] == "identity.artifact.sha256"
    assert first["left_value"] == case["receipt"]["identity"]["artifact"]["sha256"]
    assert first["right_value"] == reader.file_sha256(str(case["wheel"]))
    assert verify["integrity"]["artifact_sha256_recheck"] is False
    assert verify["recompute"]["status"] == "rejected"
    assert verify["reread"]["artifact_unchanged"] is True
    assert verify["reread"]["artifact_sha256_before"] == first["right_value"]


def test_verify_rebuilt_artifact_same_content_different_mtime_is_mismatch(tmp_path, case):
    """重封一次（内容不变、容器事实变了）：整件 sha 变 -> 第一处分歧仍是 0 号槽。"""
    make_wheel(case["wheel"], mtime=(2026, 2, 3, 4, 5, 6))
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-reseal"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["first_divergence"]["kind"] == "artifact_sha256"
    assert verify["recompute"]["status"] == "accepted"


def test_verify_renamed_artifact_is_identity_divergence(tmp_path, case):
    renamed = Path(tmp_path) / "demo-1.0-py3-none-any.whl"
    renamed.write_bytes(case["wheel"].read_bytes())
    rc, verify, _ = run_verify(
        tmp_path, renamed, case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-renamed"
    )
    # 同名（只是换了目录）不算改名；换文件名才是身份变化。
    assert rc == EXIT_OK
    other = Path(tmp_path) / "copied-artifact.whl"
    other.write_bytes(case["wheel"].read_bytes())
    rc, verify, _ = run_verify(
        tmp_path, other, case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-copy"
    )
    assert rc == EXIT_BLOCKED
    first = verify["comparison"]["first_divergence"]
    assert first["sequence"] == 1
    assert first["field"] == "identity.artifact.filename"
    assert first["left_value"] == "demo-1.0-py3-none-any.whl"
    assert first["right_value"] == "copied-artifact.whl"


@pytest.mark.parametrize("name", ["demo-1.0.tar", "demo-1.0.bin"])
def test_verify_unsupported_container_is_input_error(tmp_path, case, name):
    target = Path(tmp_path) / name
    target.write_bytes(case["wheel"].read_bytes())
    rc, verify, out = run_verify(
        tmp_path, target, case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-unsupported"
    )
    assert rc == EXIT_INPUT
    assert verify is None
    diagnostic = out / contract.STAGING_DIR / ("%s.verify.json" % DELIVERY)
    staged = read_json(diagnostic)
    assert staged[verify_mod.DIAGNOSTIC_KEY] is True
    assert staged["comparison"]["status"] == "invalid_input"


# ── manifest / profile 改 ──────────────────────────────────────────────────
def test_verify_manifest_fact_tamper_is_input_divergence(tmp_path, case):
    manifest = json.loads(json.dumps(case["manifest"]))
    manifest["entries"][0]["facts"]["zip.mtime"] = "1999-01-01T00:00:00"
    manifest_path = write_json(Path(tmp_path) / "tampered.manifest.json", manifest)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], manifest_path, case["profile_path"], case["receipt_path"], name="out-manifest"
    )
    assert rc == EXIT_BLOCKED
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "field"
    assert first["field"] == "identity.manifest.sha256"
    assert verify["reread"]["manifest_match"] is False
    assert verify["integrity"]["manifest_sha256_recheck"] is False


def test_verify_manifest_label_tamper_keeps_semantics_but_breaks_digest(tmp_path, case):
    manifest = json.loads(json.dumps(case["manifest"]))
    manifest["derived_from"]["source"] = "另一侧重新声明"
    manifest_path = write_json(Path(tmp_path) / "relabelled.manifest.json", manifest)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], manifest_path, case["profile_path"], case["receipt_path"], name="out-label"
    )
    assert rc == EXIT_BLOCKED
    assert verify["reread"]["manifest_match"] is True
    assert verify["integrity"]["manifest_sha256_recheck"] is False
    assert verify["comparison"]["first_divergence"]["field"] == "identity.manifest.sha256"


def test_verify_profile_expected_hash_tamper_hits_entry_axis(tmp_path, case):
    profile = json.loads(case["profile_path"].read_text(encoding="utf-8"))
    profile["scope"]["required_entries"][0]["sha256"] = "d" * 64
    profile_path = write_json(Path(tmp_path) / "tampered.profile.json", profile)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], profile_path, case["receipt_path"], name="out-profile"
    )
    assert rc == EXIT_BLOCKED
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "entry_hash"
    assert first["field"] == "coverage.required_entries.expected_sha256"
    assert first["path"] == "demo/__init__.py"
    assert verify["recompute"]["status"] == "rejected"
    assert verify["integrity"]["profile_sha256_recheck"] is False


def test_verify_profile_organ_version_tamper_is_incomplete(tmp_path, case):
    profile = json.loads(case["profile_path"].read_text(encoding="utf-8"))
    profile["scope"]["required_auditors"][0]["version"] = "2"
    profile_path = write_json(Path(tmp_path) / "version.profile.json", profile)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], profile_path, case["receipt_path"], name="out-version"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "incomplete"
    assert verify["recompute"]["status"] == "incomplete"
    assert verify["recompute"]["coverage_summary"]["required_auditor_checked"] == 0
    first = verify["comparison"]["first_divergence"]
    assert first["kind"] == "coverage"
    assert first["field"] == "coverage.auditors.status"


# ── incomplete：缺读取器 / 覆盖不完整 / 超预算 ──────────────────────────────
def test_verify_missing_organ_adapter_is_incomplete_not_match(tmp_path, case):
    profile = make_profile(case["required"], organ="merge-fidelity")
    profile_path = write_json(Path(tmp_path) / "no-adapter.profile.json", profile)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], profile_path, case["receipt_path"], name="out-no-adapter"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "incomplete"
    assert verify["recompute"]["status"] == "incomplete"
    assert verify["comparison"]["first_divergence"] is not None


def test_verify_incomplete_manifest_coverage_is_incomplete(tmp_path, case):
    wheel = make_wheel(
        Path(tmp_path) / "demo-1.0-py3-none-any.whl",
        extra={"../evil.py": b"x"},
        broken_record=("demo/core.py", "A" * 43),
    )
    rc, manifest, out = run_inspect(tmp_path, wheel, name="out-broken")
    assert rc == EXIT_BLOCKED and manifest["coverage"]["status"] == "incomplete"
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    profile_path = write_json(
        Path(tmp_path) / "broken.profile.json",
        make_profile([("demo/__init__.py", shas["demo/__init__.py"])]),
    )
    manifest_path = out / ("%s.manifest.json" % DELIVERY)
    rc, receipt, _ = run_accept(tmp_path, wheel, manifest_path, profile_path, name="out-broken-accept")
    assert rc == EXIT_BLOCKED and receipt["status"] == "incomplete"
    receipt_path = Path(tmp_path) / "out-broken-accept" / ("%s.receipt.json" % DELIVERY)
    rc, verify, _ = run_verify(
        tmp_path, wheel, manifest_path, profile_path, receipt_path, name="out-broken-verify"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "incomplete"
    assert verify["recompute"]["status"] == "incomplete"
    assert verify["comparison"]["mismatch_count"] == 0
    assert verify["comparison"]["first_divergence"] is None


def test_verify_budget_exceeded_is_incomplete(tmp_path, case):
    profile = make_profile(
        case["required"], budget={"max_entries": 1, "max_entry_bytes": 33554432, "max_total_bytes": 134217728}
    )
    profile_path = write_json(Path(tmp_path) / "tiny-budget.profile.json", profile)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], profile_path, case["receipt_path"], name="out-budget"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "incomplete"
    assert verify["recompute"]["status"] == "incomplete"
    assert verify["recompute"]["coverage_summary"]["required_entry_checked"] == 0


def test_verify_receipt_accepted_but_recompute_incomplete_never_matches(tmp_path, case):
    profile = make_profile(case["required"], organ="merge-fidelity")
    profile_path = write_json(Path(tmp_path) / "accepted-but-incomplete.profile.json", profile)
    rc, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], profile_path, case["receipt_path"], name="out-aci"
    )
    assert rc == EXIT_BLOCKED
    assert verify["receipt_ref"]["status"] == "accepted"
    assert verify["recompute"]["status"] == "incomplete"
    assert verify["comparison"]["status"] != "match"


# ── schema / 语义拒绝（3）─────────────────────────────────────────────────
NEGATIVE_VERIFY = [
    ("trusts_numbers", lambda payload: payload["recompute"].update(trusted_receipt_numbers=True), True),
    ("trusts_results", lambda payload: payload["recompute"].update(trusted_receipt_results=True), True),
    ("exit_code_five", lambda payload: payload.update(exit_code=5), True),
    ("scope_correctness", lambda payload: payload["integrity"].update(scope="correctness"), True),
    ("not_performed", lambda payload: payload["recompute"].update(performed=False), True),
    ("source_receipt", lambda payload: payload["recompute"].update(source="receipt"), True),
    ("artifact_changed", lambda payload: payload["reread"].update(artifact_unchanged=False), True),
    (
        "match_with_divergence",
        lambda payload: payload["comparison"].update(
            first_divergence={"kind": "field", "sequence": 0, "left_value": "a", "right_value": "b"}
        ),
        True,
    ),
    ("mismatch_without_divergence", lambda payload: payload["comparison"].update(status="mismatch"), True),
    (
        "match_but_counts",
        lambda payload: payload["comparison"].update(mismatch_count=3),
        False,
    ),
    (
        "first_divergence_mismatch_with_recompute",
        lambda payload: payload["recompute"].update(
            first_divergence={"kind": "field", "sequence": 0, "left_value": "a", "right_value": "b"}
        ),
        False,
    ),
    (
        "blocking_gt_error",
        lambda payload: payload["recompute"]["finding_counts"].update(blocking=2),
        False,
    ),
    (
        "extra_key",
        lambda payload: payload.update(extra_field=1),
        True,
    ),
]


@pytest.mark.parametrize(
    "label,mutate,schema_rejects", NEGATIVE_VERIFY, ids=[item[0] for item in NEGATIVE_VERIFY]
)
def test_verify_negative_payloads_rejected(tmp_path, case, label, mutate, schema_rejects):
    _, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-base"
    )
    broken = json.loads(json.dumps(verify))
    mutate(broken)
    with pytest.raises(contract.ContractBreach):
        contract.validate_verify(broken)
    if schema_rejects:
        assert schema_errors(broken, verify_schema()) != []


def test_verify_negative_exit_code_mismatch(tmp_path, case):
    _, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-ec"
    )
    broken = json.loads(json.dumps(verify))
    broken["exit_code"] = 1
    del broken["comparison"]["first_divergence"]
    broken["comparison"]["first_divergence"] = None
    with pytest.raises(contract.ContractBreach):
        contract.validate_verify(broken)


# ── 输入缺失 / JSON 非法 / 目录白名单 ───────────────────────────────────────
@pytest.mark.parametrize("missing", ["artifact", "manifest", "profile", "receipt"])
def test_verify_missing_file_is_input_error(tmp_path, case, missing):
    paths = {
        "artifact": str(case["wheel"]),
        "manifest": str(case["manifest_path"]),
        "profile": str(case["profile_path"]),
        "receipt": str(case["receipt_path"]),
    }
    paths[missing] = str(Path(tmp_path) / "nope.json")
    out = Path(tmp_path) / ("out-missing-%s" % missing)
    rc = cli.main(
        [
            "receipt", "verify",
            "--artifact", paths["artifact"],
            "--manifest", paths["manifest"],
            "--profile", paths["profile"],
            "--receipt", paths["receipt"],
            "--out", str(out),
        ]
    )
    assert rc == EXIT_INPUT
    assert not (out / ("%s.verify.json" % DELIVERY)).exists()
    if missing != "profile":
        diagnostic = out / contract.STAGING_DIR / ("%s.verify.json" % DELIVERY)
        assert diagnostic.is_file()
        assert read_json(diagnostic)[verify_mod.DIAGNOSTIC_KEY] is True


@pytest.mark.parametrize("which", ["manifest", "profile", "receipt"])
def test_verify_invalid_json_is_input_error(tmp_path, case, which):
    bad = Path(tmp_path) / ("bad-%s.json" % which)
    bad.write_text("{not json", encoding="utf-8")
    paths = {
        "artifact": str(case["wheel"]),
        "manifest": str(case["manifest_path"]),
        "profile": str(case["profile_path"]),
        "receipt": str(case["receipt_path"]),
    }
    paths[which] = str(bad)
    out = Path(tmp_path) / ("out-json-%s" % which)
    rc = cli.main(
        [
            "receipt", "verify",
            "--artifact", paths["artifact"],
            "--manifest", paths["manifest"],
            "--profile", paths["profile"],
            "--receipt", paths["receipt"],
            "--out", str(out),
        ]
    )
    assert rc == EXIT_INPUT
    assert not (out / ("%s.verify.json" % DELIVERY)).exists()


def test_verify_receipt_delivery_mismatch_is_contract_breach(tmp_path, case):
    forged = json.loads(json.dumps(case["receipt"]))
    forged["delivery_id"] = "BP-R2-OTHER-009"
    forged["identity"]["profile"]["delivery_id"] = "BP-R2-OTHER-009"
    forged["identity"]["manifest"]["delivery_id"] = "BP-R2-OTHER-009"
    contract.seal_receipt(forged)
    forged_path = write_json(Path(tmp_path) / "other-delivery.receipt.json", forged)
    rc, verify, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-other-delivery"
    )
    assert rc == EXIT_CONTRACT
    assert verify is None
    assert (out / contract.STAGING_DIR / ("%s.verify.json" % DELIVERY)).is_file()


def test_verify_malformed_receipt_is_contract_breach(tmp_path, case):
    forged = json.loads(json.dumps(case["receipt"]))
    forged["status"] = "final"
    forged_path = write_json(Path(tmp_path) / "bad-status.receipt.json", forged)
    rc, verify, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], forged_path, name="out-bad-status"
    )
    assert rc == EXIT_CONTRACT
    assert verify is None
    staged = read_json(out / contract.STAGING_DIR / ("%s.verify.json" % DELIVERY))
    assert staged["comparison"]["status"] == "contract_breach"


def test_verify_output_dir_whitelist(tmp_path, case):
    out = Path(tmp_path) / "out-foreign"
    out.mkdir()
    (out / "evil.txt").write_text("x", encoding="utf-8")
    rc = cli.main(
        [
            "receipt", "verify",
            "--artifact", str(case["wheel"]),
            "--manifest", str(case["manifest_path"]),
            "--profile", str(case["profile_path"]),
            "--receipt", str(case["receipt_path"]),
            "--out", str(out),
        ]
    )
    assert rc == EXIT_INPUT
    assert sorted(item.name for item in out.iterdir()) == ["evil.txt"]


def test_verify_does_not_overwrite_previous_final_on_failure(tmp_path, case):
    rc, _, out = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-keep"
    )
    assert rc == EXIT_OK
    final = out / ("%s.verify.json" % DELIVERY)
    before = final.read_bytes()
    rc, _, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], Path(tmp_path) / "missing.json",
        name="out-keep",
    )
    assert rc == EXIT_INPUT
    assert final.read_bytes() == before


def test_receipt_help_and_bare_receipt(capsys):
    with pytest.raises(SystemExit) as excinfo:
        cli.main(["receipt", "--help"])
    assert excinfo.value.code == 0
    output = capsys.readouterr().out
    assert "verify" in output
    assert cli.main(["receipt"]) == EXIT_INPUT
    assert "byteproof receipt" in capsys.readouterr().err


def test_receipt_verify_help_lists_all_options(capsys):
    with pytest.raises(SystemExit) as excinfo:
        cli.main(["receipt", "verify", "--help"])
    assert excinfo.value.code == 0
    output = capsys.readouterr().out
    for flag in ("--artifact", "--manifest", "--profile", "--receipt", "--out", "--party-id", "--json"):
        assert flag in output


# ── 与 docs/schemas 的机械对账 ─────────────────────────────────────────────
def test_contract_constants_match_verify_schema():
    schema = verify_schema()
    assert contract.VERIFY_SCHEMA == schema["properties"]["schema"]["const"]
    assert list(contract.VERIFY_REQUIRED) == schema["required"]
    assert sorted(contract.COMPARISONS) == sorted(schema["properties"]["comparison"]["properties"]["status"]["enum"])
    assert contract.INTEGRITY_SCOPE == schema["properties"]["integrity"]["properties"]["scope"]["const"]
    assert contract.RECOMPUTE_SOURCE == schema["properties"]["recompute"]["properties"]["source"]["const"]
    recompute = schema["properties"]["recompute"]["properties"]
    assert recompute["performed"]["const"] is True
    assert recompute["trusted_receipt_numbers"]["const"] is False
    assert recompute["trusted_receipt_results"]["const"] is False
    assert schema["properties"]["reread"]["properties"]["artifact_unchanged"]["const"] is True
    assert schema["properties"]["exit_code"]["enum"] == [0, 1, 2, 3]
    assert sorted(schema["properties"]["comparison"]["properties"]["status"]["enum"]) == sorted(contract.COMPARISONS)
    assert list(contract.STATUSES) == schema["properties"]["receipt_ref"]["properties"]["status"]["enum"]
    assert list(contract.FORMATS) == schema["definitions"]["artifact"]["properties"]["format"]["enum"]
    assert list(contract.DIVERGENCE_KINDS) == schema["definitions"]["divergence"]["properties"]["kind"]["enum"]
    assert contract.SHA256_RE.pattern == schema["definitions"]["sha256"]["pattern"]
    assert contract.DELIVERY_ID_RE.pattern == schema["definitions"]["delivery_id"]["pattern"]
    assert set(contract.COMPARISON_EXIT) == set(contract.COMPARISONS)
    assert contract.COMPARISON_EXIT["match"] == 0
    assert set(contract.COMPARISON_EXIT[key] for key in ("mismatch", "incomplete")) == {1}
    assert contract.COMPARISON_EXIT["invalid_input"] == 2
    assert contract.COMPARISON_EXIT["contract_breach"] == 3
    assert set(contract.KINDS) == {"manifest", "profile", "receipt", "verify"}
    assert "verify" in contract.IMPLEMENTED_KINDS


def test_verify_schema_required_blocks_reconciled_with_payload(tmp_path, case):
    schema = verify_schema()
    _, verify, _ = run_verify(
        tmp_path, case["wheel"], case["manifest_path"], case["profile_path"], case["receipt_path"], name="out-req"
    )
    assert schema["properties"]["receipt_ref"]["required"] == [
        "delivery_id",
        "sha256",
        "status",
        "receipt_digest",
        "artifact_sha256",
        "manifest_sha256",
    ]
    assert set(verify["receipt_ref"]) == set(schema["properties"]["receipt_ref"]["required"])
    assert set(verify["reread"]) == set(schema["properties"]["reread"]["required"])
    assert set(verify["recompute"]) == set(schema["properties"]["recompute"]["required"])
    assert set(verify["integrity"]) == set(schema["properties"]["integrity"]["required"])
    assert set(verify["comparison"]) == set(schema["properties"]["comparison"]["required"])
    assert set(verify["recompute"]["coverage_summary"]) == set(
        schema["definitions"]["coverage_summary"]["required"]
    )
    assert set(verify["recompute"]["finding_counts"]) == set(schema["definitions"]["finding_counts"]["required"])