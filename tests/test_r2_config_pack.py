"""R2.1c ``config-drift`` 真实适配（单包配置对）的判定面测试。

工件是**真实 zip**：``config/old.json`` 与 ``config/new.json`` 是容器里的两个真实条目，
由适配器用 ``zipfile`` 读字节、做 JSON Pointer 叶子 diff、标注值族，再把条目交给器官。
本文件**不**构造“预解析 diff”充数：正例负例都从 zip 字节出发。

覆盖七类判据：

1. **真实衔接**：K8s 风格资源 ``resources.limits.memory: 1Gi -> 512Mi`` → `pack accept`
   `rejected` rc1，findings 含器官的阻断结论（``cfg-gate`` error），location 指到
   ``config/new.json#/<JSON Pointer>``，必需条目/器官覆盖完整，回执 schema 合法、摘要稳定。
2. **纯书写**：``"1.0" -> "1"`` → `accepted` rc0，``cfg-cosmetic`` info，无阻断。
3. **无差异**：两份快照相同 → `accepted` rc0，只有 ``cfg-summary``。
4. **成员缺失 / 内容非法**：缺 ``config/old.json`` → incomplete rc1（不得 accepted）；
   JSON 非法 / 顶层非对象 / 重复键 → rc2（输入不合法），不出回执。
5. **篡改**：改 zip 内 config 字节并重新 inspect → 旧 profile 的必需条目 hash 对不上 →
   rejected 且定位到条目；适配器读到的字节与本次重读条目不一致 → 契约违约 rc3。
6. **receipt verify 复用同一路径**：重算一致 → match rc0；伪造回执 → mismatch rc1，
   第一分歧落在 findings 轴。
7. **适配器哨兵**：monkeypatch 记录/伪造成员字节，证明器官输入确实来自那两个真实文件
   （而非硬编码），且字节被本次重读的条目 sha 钉死。

``size``/``hash`` 一律从字节重算；不适用的器官与 tar/tar.gz 仍不在本批（R2.1d+）。
"""

from __future__ import annotations

import copy
import hashlib
import json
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
from byteproof.pack import config_pair, contract  # noqa: E402

DELIVERY = "BP-CFG-1"
CONFIG_CHECKS = ("cfg-resource-shrink", "cfg-cosmetic", "cfg-gate", "cfg-summary", "cfg-indeterminate")

#: 记忆指针：K8s 风格资源收缩（器官判 ``资源·收缩``）。
MEMORY_POINTER = "/spec/template/spec/containers/0/resources/limits/memory"
#: 中性路径：值族归一后可判纯书写（不命中资源/暴露/配置路径规则）。
NEUTRAL_POINTER = "/spec/strategy/rollingUpdate/maxSurge"


# ── 真实容器与对象夹具 ──────────────────────────────────────────────────────
def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def deployment(memory="1Gi", max_surge="1.0"):
    """两份配置快照的公共骨架（深拷贝后改一个值就是一对差异）。"""
    return {
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "spec": {
            "replicas": 2,
            "strategy": {"rollingUpdate": {"maxSurge": max_surge}},
            "template": {
                "spec": {
                    "containers": [
                        {
                            "name": "app",
                            "image": "registry.example/app:1.2.3",
                            "resources": {"limits": {"memory": memory, "cpu": "100m"}},
                            "env": [{"name": "MODE", "value": "prod"}],
                        }
                    ]
                }
            },
        },
    }


def _json_bytes(document) -> bytes:
    if isinstance(document, (bytes, bytearray)):
        return bytes(document)
    return json.dumps(document, ensure_ascii=False, indent=2, sort_keys=True).encode("utf-8")


def config_files(old_doc, new_doc, extra=None) -> dict:
    files = {
        "app/__init__.py": b"VALUE = 1\n",
        "config/old.json": _json_bytes(old_doc),
        "config/new.json": _json_bytes(new_doc),
    }
    files.update(extra or {})
    return files


def make_zip(path, files) -> Path:
    path = Path(path)
    with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in sorted(files.items()):
            archive.writestr(name, data)
    return path


def read_json(path):
    with Path(path).open("r", encoding="utf-8") as handle:
        return json.load(handle)


def write_json(path, payload):
    with Path(path).open("w", encoding="utf-8") as handle:
        json.dump(payload, handle, ensure_ascii=False, indent=2)
    return Path(path)


def make_profile(required, *, adapter=config_pair.ADAPTER_ID, checks=CONFIG_CHECKS, version="1", fmt="zip"):
    return {
        "schema": "byteproof.r2.profile/1",
        "delivery_id": DELIVERY,
        "policy": {"id": "byteproof.acceptance", "version": "1"},
        "scope": {
            "artifact_format": fmt,
            "required_entries": [
                {"path": path, "sha256": sha, "reason": "配置对成员与工件清单必备"} for path, sha in required
            ],
            "required_auditors": [
                {
                    "organ": "config-drift",
                    "version": version,
                    "required": True,
                    "input_adapter": adapter,
                    "required_checks": list(checks),
                }
            ],
        },
        "allowances": {
            "metadata_facts": [],
            "budget": [],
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


def inspect_zip(root, archive, name="out-inspect"):
    out = Path(root) / name
    out.mkdir(parents=True, exist_ok=True)
    rc = cli.main(
        ["pack", "inspect", "--artifact", str(archive), "--delivery-id", DELIVERY, "--out", str(out)]
    )
    manifest_path = out / ("%s.manifest.json" % DELIVERY)
    manifest = read_json(manifest_path) if manifest_path.is_file() else None
    return rc, manifest, manifest_path


def run_accept(root, archive, manifest_path, profile_path, name="out-accept", extra=None):
    out = Path(root) / name
    out.mkdir(parents=True, exist_ok=True)
    argv = [
        "pack",
        "accept",
        "--artifact",
        str(archive),
        "--manifest",
        str(manifest_path),
        "--profile",
        str(profile_path),
        "--out",
        str(out),
    ]
    argv += list(extra or [])
    rc = cli.main(argv)
    receipt_path = out / ("%s.receipt.json" % DELIVERY)
    return rc, (read_json(receipt_path) if receipt_path.is_file() else None), out


def run_verify(root, archive, manifest_path, profile_path, receipt_path, name="out-verify"):
    out = Path(root) / name
    out.mkdir(parents=True, exist_ok=True)
    rc = cli.main(
        [
            "receipt",
            "verify",
            "--artifact",
            str(archive),
            "--manifest",
            str(manifest_path),
            "--profile",
            str(profile_path),
            "--receipt",
            str(receipt_path),
            "--out",
            str(out),
        ]
    )
    verify_path = out / ("%s.verify.json" % DELIVERY)
    return rc, (read_json(verify_path) if verify_path.is_file() else None), out


def build_case(root, old_doc, new_doc, *, required=("config/old.json", "config/new.json"), archive_name="cfg-1.0.zip"):
    """真实 zip + inspect 出的 manifest + 指向两个成员的 profile。"""
    root = Path(root)
    archive = make_zip(root / archive_name, config_files(old_doc, new_doc))
    rc, manifest, manifest_path = inspect_zip(root, archive)
    assert rc == EXIT_OK, "夹具自身必须 inspect 干净"
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    profile_path = write_json(root / "profile.json", make_profile([(path, shas[path]) for path in required]))
    return {
        "archive": archive,
        "manifest": manifest,
        "manifest_path": manifest_path,
        "profile_path": profile_path,
        "shas": shas,
        "delivery": DELIVERY,
    }


def findings_by_rule(receipt, rule_id):
    return [item for item in receipt["findings"] if item["rule_id"] == rule_id]


# ── 1. 正例：资源收缩 -> rejected，location 指到 JSON Pointer ───────────────
def test_config_pack_resource_shrink_is_rejected_with_pointer_location(tmp_path):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))
    rc, receipt, out = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])

    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    assert receipt["exit_code"] == 1
    contract.validate_receipt(receipt)

    coverage = receipt["coverage"]
    assert coverage["manifest_status"] == "complete"
    assert [item["status"] for item in coverage["required_entries"]] == ["checked", "checked"]
    assert [(item["organ"], item["status"]) for item in coverage["auditors"]] == [("config-drift", "checked")]
    assert coverage["summary"]["status"] == "complete"
    assert coverage["summary"]["required_auditor_checked"] == 1

    shrink = findings_by_rule(receipt, "cfg-resource-shrink")
    assert len(shrink) == 1
    assert shrink[0]["organ"] == "config-drift"
    assert shrink[0]["severity"] == "warn"
    assert shrink[0]["blocking"] is False
    assert shrink[0]["location"]["path"] == "config/new.json#%s" % MEMORY_POINTER
    assert shrink[0]["location"]["field"] == "memory"
    assert shrink[0]["location"]["entry_id"].endswith("!/config/new.json")
    assert shrink[0]["evidence"]["class"] == "资源·收缩"
    assert shrink[0]["evidence"]["left"]["text"] == "1Gi"
    assert shrink[0]["evidence"]["right"]["text"] == "512Mi"
    assert shrink[0]["evidence"]["pair"] == {"old": "config/old.json", "new": "config/new.json"}

    gate = findings_by_rule(receipt, "cfg-gate")
    assert len(gate) == 1
    assert gate[0]["severity"] == "error" and gate[0]["blocking"] is True
    assert gate[0]["evidence"]["reason"] == "behavioral"
    assert "error_finding" in receipt["result"]["blocking_reasons"]
    assert receipt["result"]["incomplete_reasons"] == []

    summary = findings_by_rule(receipt, "cfg-summary")
    assert len(summary) == 1 and summary[0]["severity"] == "info"
    # 只差一个值：entry 数 = 1 条差异 + gate + summary
    assert coverage["auditors"][0]["records"] == 3


def test_config_pack_receipt_digest_is_stable(tmp_path):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))
    rc_a, receipt_a, _ = run_accept(
        tmp_path, case["archive"], case["manifest_path"], case["profile_path"], name="acc-a"
    )
    rc_b, receipt_b, _ = run_accept(
        tmp_path, case["archive"], case["manifest_path"], case["profile_path"], name="acc-b"
    )
    assert (rc_a, rc_b) == (EXIT_BLOCKED, EXIT_BLOCKED)
    assert receipt_a["receipt_digest"] == receipt_b["receipt_digest"]
    assert receipt_a["receipt_digest"] == contract.receipt_digest(receipt_a)


# ── 2. 纯书写 -> accepted ───────────────────────────────────────────────────
def test_config_pack_cosmetic_writing_is_accepted(tmp_path):
    case = build_case(tmp_path, deployment(max_surge="1.0"), deployment(max_surge="1"))
    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])

    assert rc == EXIT_OK
    assert receipt["status"] == "accepted"
    cosmetic = findings_by_rule(receipt, "cfg-cosmetic")
    assert len(cosmetic) == 1
    assert cosmetic[0]["severity"] == "info"
    assert cosmetic[0]["location"]["path"] == "config/new.json#%s" % NEUTRAL_POINTER
    assert cosmetic[0]["location"]["field"] == "maxSurge"
    assert cosmetic[0]["evidence"]["left"]["family"] == "decimal"
    assert cosmetic[0]["evidence"]["left"]["rat"] == cosmetic[0]["evidence"]["right"]["rat"]
    assert findings_by_rule(receipt, "cfg-gate") == []
    assert receipt["result"]["blocking_reasons"] == []
    assert receipt["result"]["error_count"] == 0
    contract.validate_receipt(receipt)


# ── 3. 无差异 -> accepted ──────────────────────────────────────────────────
def test_config_pack_identical_snapshots_are_accepted(tmp_path):
    case = build_case(tmp_path, deployment(), deployment())
    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])

    assert rc == EXIT_OK
    assert receipt["status"] == "accepted"
    assert [item["rule_id"] for item in receipt["findings"]] == ["cfg-summary"]
    evidence = receipt["findings"][0]["evidence"]
    assert evidence["summary"]["total"] == 0
    assert evidence["blocked"] is False
    assert receipt["coverage"]["auditors"][0]["records"] == 1


# ── 4. 成员缺失 / 内容非法 ─────────────────────────────────────────────────
def test_config_pack_missing_member_is_incomplete(tmp_path):
    root = Path(tmp_path)
    archive = make_zip(root / "cfg-half.zip", {"app/__init__.py": b"VALUE = 1\n", "config/new.json": _json_bytes(deployment())})
    rc_inspect, manifest, manifest_path = inspect_zip(root, archive)
    assert rc_inspect == EXIT_OK
    shas = {entry["path"]: entry["sha256"] for entry in manifest["entries"]}
    profile_path = write_json(root / "profile-half.json", make_profile([("config/new.json", shas["config/new.json"])]))

    rc, receipt, _ = run_accept(root, archive, manifest_path, profile_path, name="acc-half")
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    assert receipt["status"] != "accepted"
    auditor = receipt["coverage"]["auditors"][0]
    assert auditor["status"] == "missing_reader"
    assert any("config/old.json" in note for note in auditor["notes"])
    assert "required_auditor_missing_reader" in receipt["result"]["incomplete_reasons"]
    assert receipt["result"]["blocking_reasons"] == []


@pytest.mark.parametrize(
    "bad_bytes",
    [
        b'{"spec": {not json',
        b'[{"spec": 1}]',
        b'{"spec": {"a": 1, "a": 2}}',
    ],
    ids=["invalid-json", "non-object", "duplicate-keys"],
)
def test_config_pack_invalid_member_content_is_input_error(tmp_path, bad_bytes):
    case = build_case(tmp_path, bad_bytes, deployment())
    rc, receipt, out = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])
    assert rc == EXIT_INPUT
    assert receipt is None
    assert not (out / ("%s.receipt.json" % DELIVERY)).exists()


# ── 5. 篡改 ────────────────────────────────────────────────────────────────
def test_config_pack_tampered_config_bytes_rejected_by_required_entry(tmp_path):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))
    # 同一路径上换字节：重新 inspect 得到新 manifest（新工件自洽），但旧 profile 的期望 hash 不变
    tampered = make_zip(
        Path(tmp_path) / "cfg-tampered.zip",
        config_files({"spec": {"tampered": True}}, deployment("256Mi")),
    )
    rc_inspect, manifest, manifest_path = inspect_zip(tmp_path, tampered, name="out-tampered")
    assert rc_inspect == EXIT_OK
    assert manifest["artifact"]["sha256"] != case["manifest"]["artifact"]["sha256"]

    rc, receipt, _ = run_accept(tmp_path, tampered, manifest_path, case["profile_path"], name="acc-tampered")
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "rejected"
    entries = {item["path"]: item for item in receipt["coverage"]["required_entries"]}
    assert entries["config/old.json"]["status"] == "hash_mismatch"
    assert entries["config/new.json"]["status"] == "hash_mismatch"
    assert "required_entry_hash_mismatch" in receipt["result"]["blocking_reasons"]
    finding = findings_by_rule(receipt, "required-entry-hash-mismatch")
    assert {item["location"]["path"] for item in finding} == {"config/old.json", "config/new.json"}
    # 器官仍按真实字节跑（工件与 manifest 自洽），但不影响必需条目 hash 的拒绝结论
    assert receipt["coverage"]["auditors"][0]["status"] == "checked"
    assert receipt["coverage"]["summary"]["status"] == "incomplete"


def test_config_pack_adapter_rejects_bytes_that_do_not_match_reread(tmp_path, monkeypatch):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))

    def forged(_archive, _member, _max_bytes):
        return b'{"spec": {"forged": true}}'

    monkeypatch.setattr(config_pair, "zip_member_bytes", forged)
    rc, receipt, out = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])
    assert rc == EXIT_CONTRACT
    assert receipt is None
    assert not (out / ("%s.receipt.json" % DELIVERY)).exists()


# ── 6. receipt verify 复用同一适配/重算路径 ────────────────────────────────
def _accepted_receipt(tmp_path, old_doc, new_doc):
    case = build_case(tmp_path, old_doc, new_doc)
    rc, receipt, out = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])
    return case, rc, receipt, out / ("%s.receipt.json" % DELIVERY)


def test_config_pack_receipt_verify_matches(tmp_path):
    case, rc_accept, receipt, receipt_path = _accepted_receipt(tmp_path, deployment("1Gi"), deployment("512Mi"))
    assert rc_accept == EXIT_BLOCKED
    rc, verify, _ = run_verify(
        tmp_path, case["archive"], case["manifest_path"], case["profile_path"], receipt_path
    )
    assert rc == EXIT_OK
    assert verify["comparison"]["status"] == "match"
    assert verify["comparison"]["first_divergence"] is None
    assert verify["comparison"]["mismatch_count"] == 0
    assert verify["recompute"]["status"] == "rejected"
    assert verify["recompute"]["trusted_receipt_numbers"] is False
    contract.validate_verify(verify)


def test_config_pack_receipt_verify_forged_receipt_is_mismatch(tmp_path):
    case, _, receipt, receipt_path = _accepted_receipt(tmp_path, deployment("1Gi"), deployment("512Mi"))
    forged = copy.deepcopy(receipt)
    shrink = findings_by_rule(forged, "cfg-resource-shrink")[0]
    shrink["evidence"]["right"] = None
    contract.seal_receipt(forged)
    forged_path = write_json(Path(tmp_path) / "forged.receipt.json", forged)

    rc, verify, _ = run_verify(
        tmp_path, case["archive"], case["manifest_path"], case["profile_path"], forged_path, name="ver-forged"
    )
    assert rc == EXIT_BLOCKED
    assert verify["comparison"]["status"] == "mismatch"
    first = verify["comparison"]["first_divergence"]
    assert first is not None
    assert first["kind"] == "finding"
    assert first["field"].startswith("findings.")
    assert verify["comparison"]["mismatch_count"] >= 1
    # 重算数值不来自被核回执：器官仍跑出 3 条记录
    assert verify["recompute"]["coverage_summary"]["required_auditor_checked"] == 1


# ── 7. 适配器哨兵：输入确实来自两个真实文件 ────────────────────────────────
def test_config_pack_adapter_reads_the_two_real_members(tmp_path, monkeypatch):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))
    calls = []
    real = config_pair.zip_member_bytes

    def spy(archive_path, member, max_bytes):
        calls.append((Path(archive_path).name, member))
        return real(archive_path, member, max_bytes)

    monkeypatch.setattr(config_pair, "zip_member_bytes", spy)
    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])
    assert rc == EXIT_BLOCKED
    assert calls == [(case["archive"].name, "config/old.json"), (case["archive"].name, "config/new.json")]
    assert findings_by_rule(receipt, "cfg-resource-shrink")


def test_config_pack_adapter_follows_member_content(tmp_path):
    """同一对路径、不同字节 -> 不同结论（证明不是硬编码的“固定差异”）。"""
    shrink = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"), archive_name="a.zip")
    rc_a, receipt_a, _ = run_accept(tmp_path, shrink["archive"], shrink["manifest_path"], shrink["profile_path"], name="acc-a")
    assert rc_a == EXIT_BLOCKED

    same = build_case(tmp_path, deployment("1Gi"), deployment("1Gi"), archive_name="b.zip")
    # 第二份 profile 用自己的 manifest 条目 hash
    rc_b, receipt_b, _ = run_accept(tmp_path, same["archive"], same["manifest_path"], same["profile_path"], name="acc-b")
    assert rc_b == EXIT_OK
    assert receipt_a["receipt_digest"] != receipt_b["receipt_digest"]


# ── 8. 不可判定 / 新增 / 未实现的适配器 ───────────────────────────────────
def test_config_pack_ambiguous_unit_is_indeterminate_and_blocks(tmp_path):
    old = deployment()
    new = deployment()
    # 中性段名：无数量/时长路径提示，"5m" 两族都能解析且值不同 -> 器官判不可判定
    old["spec"]["window"] = "5m"
    new["spec"]["window"] = "6m"
    case = build_case(tmp_path, old, new)
    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])

    assert rc == EXIT_BLOCKED
    indeterminate = findings_by_rule(receipt, "cfg-indeterminate")
    assert len(indeterminate) == 1
    assert indeterminate[0]["severity"] == "warn"
    assert indeterminate[0]["evidence"]["reason"] == "ambiguous_unit_family"
    assert indeterminate[0]["location"]["path"] == "config/new.json#/spec/window"
    assert findings_by_rule(receipt, "cfg-gate")[0]["evidence"]["reason"] == "indeterminate"


def test_config_pack_added_key_blocks_by_default(tmp_path):
    old = deployment()
    new = deployment()
    new["spec"]["paused"] = True
    case = build_case(tmp_path, old, new)
    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], case["profile_path"])

    assert rc == EXIT_BLOCKED
    change = findings_by_rule(receipt, "cfg-config-change")
    assert len(change) == 1
    assert change[0]["evidence"]["kind"] == "added"
    assert change[0]["location"]["path"] == "config/new.json#/spec/paused"
    assert findings_by_rule(receipt, "cfg-gate")


def test_config_pack_unknown_adapter_remains_incomplete(tmp_path):
    case = build_case(tmp_path, deployment("1Gi"), deployment("512Mi"))
    profile = make_profile([(path, case["shas"][path]) for path in ("config/old.json", "config/new.json")])
    profile["scope"]["required_auditors"][0]["input_adapter"] = "config-drift.config-files/1"
    profile_path = write_json(Path(tmp_path) / "profile-adapter.json", profile)

    rc, receipt, _ = run_accept(tmp_path, case["archive"], case["manifest_path"], profile_path, name="acc-adapter")
    assert rc == EXIT_BLOCKED
    assert receipt["status"] == "incomplete"
    auditor = receipt["coverage"]["auditors"][0]
    assert auditor["status"] == "missing_reader"
    assert any(config_pair.ADAPTER_ID in note for note in auditor["notes"])


# ── 9. 适配器单元面：Pointer 转义 / 数组索引 / 值族 ─────────────────────────
def test_config_pair_pointer_escaping_and_array_indices():
    old = {"a/b": {"~c": 1}, "list": [1, 2], "drop": True}
    new = {"a/b": {"~c": 2}, "list": [1, 3], "add": None}
    entries = {entry["path"]: entry for entry in config_pair.diff_trees(old, new)}
    assert set(entries) == {"/a~1b/~0c", "/add", "/drop", "/list/1"}
    assert entries["/a~1b/~0c"]["kind"] == "changed"
    assert entries["/list/1"]["kind"] == "changed"
    assert entries["/add"]["kind"] == "added" and entries["/add"]["left"] is None
    assert entries["/drop"]["kind"] == "removed" and entries["/drop"]["right"] is None


def test_config_pair_value_family_inference():
    assert config_pair.value_node("/x", "1Gi") == {"family": "quantity", "raw": "1Gi"}
    assert config_pair.value_node(MEMORY_POINTER, "512Mi")["family"] == "quantity"
    assert config_pair.value_node("/spec/template/spec/containers/0/resources/limits/cpu", "100m")["family"] == "quantity"
    assert config_pair.value_node("/x", "30s") == {"family": "duration", "raw": "30s"}
    assert config_pair.value_node("/x", "1.0") == {"family": "decimal", "raw": "1.0"}
    assert config_pair.value_node("/x", 3) == {"family": "decimal", "raw": "3"}
    assert config_pair.value_node("/x", True) == {"family": "bool", "raw": "true"}
    assert config_pair.value_node("/x", None) == {"family": "null", "state": "null"}
    assert config_pair.value_node("/x", "") == {"family": "null", "state": "empty"}
    assert config_pair.value_node("/x", "hello") == {"family": "string", "raw": "hello"}
    ambiguous = config_pair.value_node("/x", "5m")
    assert ambiguous["family"] == "unknown"
    assert ambiguous["reason"] == "ambiguous_unit_family"
    assert config_pair.value_node("/spec/duration", "5m")["family"] == "duration"
    assert config_pair.value_node("/x", float("inf"))["family"] == "unknown"


def test_config_pair_flattens_empty_containers_as_opaque_leaves():
    leaves = config_pair.flatten_leaves({"empty_object": {}, "empty_array": [], "one": [0]})
    assert leaves == {"/empty_object": "{}", "/empty_array": "[]", "/one/0": 0}
    entries = config_pair.diff_trees({"a": {}}, {"a": {"x": 1}})
    assert [entry["kind"] for entry in entries] == ["removed", "added"]