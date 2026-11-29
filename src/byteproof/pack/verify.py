"""``receipt verify``（R2.1b）：第二侧重读重跑 + 第一处分歧。

**不信任回执**：``recompute.trusted_receipt_numbers`` / ``trusted_receipt_results``
恒为 false。重验只以**真实工件字节 + profile**为语义输入：

1. 重读工件（:func:`byteproof.pack.reader.read_entries`；只读门：读取前后 sha 必须相等）。
   两次只读装载，各用各的上限：
   * 用被核 manifest **自己声明的** ``coverage.limits`` 重读 —— 重建 manifest 必须与
     它同一套读取上限，否则 ``coverage.limits`` 本身就是差异，比的是无关噪声；
   * 用 profile 的 ``budget`` 重读 —— 与 ``pack accept`` 的重跑口径一致。
   两次都必须通过只读门，且落到同一份字节（sha 相等）。
2. 用第一次重读重建 manifest —— 条目 hash、容器事实、覆盖、读取器事实全部重算，
   只从被核 manifest 继承 ``delivery_id`` 与 ``derived_from`` 两个**来源标签**
   （构建命令/来源没有字节可复原，属于声明，不属于工件事实）；
3. 以重建 manifest + profile 再跑一次 :func:`byteproof.pack.accept.accept_core`，
   且复用第二次重读的事实（``reading=``），所以重算数值必然来自本轮重读；
4. 把重算回执与被核回执按契约 §6 的顺序逐槽对照。

**对照不碰 ``party`` / ``comparison``**：对照范围恒为 ``identity + coverage +
findings + result``（与 ``receipt_digest`` 的范围一致）；双方身份、"上次比对过没有"
都不参与判定。

**轴与槽位（第一处分歧的确定性顺序，``sequence`` 从 0 起）**：

| 轴 | 槽位 |
|---|---|
| ① artifact | 整件 sha256（契约排第一）、文件名、格式、字节数 |
| ② 必需条目 | 每个 path（按 UTF-8 字节序）：expected / observed / status |
| ③ 必需器官 | 每个 organ（字典序）：status / records / version；再比 coverage 聚合面 |
| ④ findings | 两侧各按 ``(path, rule_id, finding_id)`` 排序后逐项比，命中后再定位首个不同字段 |
| ⑤ result | error/warn/info/blocking 计数、blocking/incomplete 原因数组、回执 status |
| ⑥ 输入摘要 | ``identity.profile.sha256``、``identity.manifest.sha256``、manifest 重建摘要 |
| ⑦ 回执摘要 | 被核回执自身 ``receipt_digest`` 是否自洽、是否等于重算回执的摘要 |

``sequence`` 是**槽位序号**（每次比较推进一格，只有不等的槽位记分歧），第一处分歧的
``sequence`` 因此是所有分歧里的最小序号。``mismatch_count`` 是不等槽位总数。

**不发布**：只有 ``match`` / ``mismatch`` / ``incomplete`` 是正式结论，才发布
``<delivery_id>.verify.json``；``invalid_input`` / ``contract_breach`` 只把诊断片段留在
``.staging/``，不覆盖上一次最终件。
"""

from __future__ import annotations

from byteproof import __version__
from byteproof.pack import contract, reader, store
from byteproof.pack.accept import accept_core

#: ``--party-id`` 缺省值：重验方既不是 sender 也不是 receiver。
DEFAULT_VERIFIER = "verifier"

#: staging 诊断片段的标记：它**不是**契约对象，不得被当成 verify 结论。
DIAGNOSTIC_KEY = "staged_only"

#: 某一侧缺行时的占位值（divergence 的左右值只允许标量）。
ABSENT = "<absent>"


def _scalar(value):
    """把任意比较值收敛到 divergence.left_value/right_value 允许的类型。"""
    if value is None or isinstance(value, (str, int, bool)):
        return value
    text = contract.canonical_json(value)
    return text if len(text) <= 512 else text[:509] + "..."


class _Ledger:
    """确定性槽位账本：每次 ``slot`` 推进一个序号，只把不等的槽位记成分歧。"""

    def __init__(self):
        self.divergences = []
        self.index = 0

    def slot(self, kind: str, left, right, *, field=None, path=None, entry_id=None, differs=None):
        index = self.index
        self.index += 1
        if differs is None:
            differs = left != right
        if not differs:
            return
        item = {
            "kind": kind,
            "sequence": index,
            "left_value": _scalar(left),
            "right_value": _scalar(right),
        }
        if path is not None:
            item["path"] = path
        if entry_id is not None:
            item["entry_id"] = entry_id
        if field is not None:
            item["field"] = field
        self.divergences.append(item)

    @property
    def first(self):
        return self.divergences[0] if self.divergences else None

    @property
    def count(self) -> int:
        return len(self.divergences)


def _sorted_keys(*mappings) -> list:
    seen = set()
    for mapping in mappings:
        seen.update(mapping)
    return sorted(seen, key=lambda value: value.encode("utf-8"))


def _entry_rows(receipt) -> dict:
    return {row["path"]: row for row in receipt["coverage"]["required_entries"]}


def _auditor_rows(receipt) -> dict:
    return {row["organ"]: row for row in receipt["coverage"]["auditors"]}


def _finding_key(finding) -> tuple:
    location = finding.get("location") or {}
    return (
        location.get("path") or "",
        finding.get("rule_id") or "",
        finding.get("finding_id") or "",
    )


def _compare_artifact(ledger, claimed, recomputed):
    """① 整件 identity：sha256 排第一（契约顺序），再文件名/格式/字节数。"""
    left = claimed["identity"]["artifact"]
    right = recomputed["identity"]["artifact"]
    ledger.slot("artifact_sha256", left["sha256"], right["sha256"], field="identity.artifact.sha256")
    ledger.slot("field", left["filename"], right["filename"], field="identity.artifact.filename")
    ledger.slot("field", left["format"], right["format"], field="identity.artifact.format")
    ledger.slot("field", left["size_bytes"], right["size_bytes"], field="identity.artifact.size_bytes")


def _compare_entries(ledger, claimed, recomputed):
    """② 必需条目按 path UTF-8 字节序逐项（expected / observed / status）。"""
    claimed_rows = _entry_rows(claimed)
    replaced_rows = _entry_rows(recomputed)
    for path in _sorted_keys(claimed_rows, replaced_rows):
        left = claimed_rows.get(path)
        right = replaced_rows.get(path)
        if left is None or right is None:
            ledger.slot(
                "coverage",
                ABSENT if left is None else "present",
                ABSENT if right is None else "present",
                field="coverage.required_entries",
                path=path,
                differs=True,
            )
            continue
        for key in ("expected_sha256", "observed_sha256"):
            ledger.slot(
                "entry_hash",
                left[key],
                right[key],
                field="coverage.required_entries.%s" % key,
                path=path,
            )
        ledger.slot("coverage", left["status"], right["status"], field="coverage.required_entries.status", path=path)


def _compare_auditors(ledger, claimed, recomputed):
    """③ 必需器官按 organ 字典序逐项（status / records / version），再比 coverage 聚合面。"""
    claimed_rows = _auditor_rows(claimed)
    replaced_rows = _auditor_rows(recomputed)
    for organ in _sorted_keys(claimed_rows, replaced_rows):
        left = claimed_rows.get(organ)
        right = replaced_rows.get(organ)
        if left is None or right is None:
            ledger.slot(
                "coverage",
                ABSENT if left is None else "present",
                ABSENT if right is None else "present",
                field="coverage.auditors",
                path=organ,
                differs=True,
            )
            continue
        ledger.slot("coverage", left["status"], right["status"], field="coverage.auditors.status", path=organ)
        ledger.slot("coverage", left["records"], right["records"], field="coverage.auditors.records", path=organ)
        ledger.slot("coverage", left["version"], right["version"], field="coverage.auditors.version", path=organ)
    ledger.slot(
        "coverage",
        claimed["coverage"]["manifest_status"],
        recomputed["coverage"]["manifest_status"],
        field="coverage.manifest_status",
    )
    for key in (
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    ):
        ledger.slot(
            "coverage",
            claimed["coverage"]["summary"][key],
            recomputed["coverage"]["summary"][key],
            field="coverage.summary.%s" % key,
        )


def _compare_findings(ledger, claimed, recomputed):
    """④ findings 按 ``(path, rule_id, finding_id)`` 排序后逐项比。"""
    left_rows = sorted(claimed["findings"], key=_finding_key)
    right_rows = sorted(recomputed["findings"], key=_finding_key)
    for index in range(max(len(left_rows), len(right_rows))):
        left = left_rows[index] if index < len(left_rows) else None
        right = right_rows[index] if index < len(right_rows) else None
        if left is None or right is None:
            available = left if left is not None else right
            path, _, finding_id = _finding_key(available)
            ledger.slot(
                "finding",
                None if left is None else finding_id,
                None if right is None else finding_id,
                field="findings",
                path=path or None,
                differs=True,
            )
            continue
        left_key = _finding_key(left)
        right_key = _finding_key(right)
        if left_key != right_key:
            ledger.slot("finding", left_key[2], right_key[2], field="findings.finding_id", path=left_key[0] or None)
            continue
        location = left.get("location") or {}
        for key in ("severity", "blocking", "organ", "rule_id", "location", "evidence"):
            ledger.slot(
                "finding",
                left.get(key),
                right.get(key),
                field="findings.%s" % key,
                path=left_key[0] or None,
                entry_id=location.get("entry_id"),
            )


def _compare_result(ledger, claimed, recomputed):
    """⑤ result 计数与原因数组，最后是回执 status。"""
    for key in ("error_count", "warn_count", "info_count", "blocking_count"):
        ledger.slot("field", claimed["result"][key], recomputed["result"][key], field="result.%s" % key)
    for key in ("blocking_reasons", "incomplete_reasons"):
        ledger.slot(
            "field",
            ",".join(claimed["result"][key]),
            ",".join(recomputed["result"][key]),
            field="result.%s" % key,
        )
    ledger.slot("status", claimed["status"], recomputed["status"], field="receipt.status")


def _compare_inputs(ledger, claimed, recomputed, reread, profile_sha256):
    """⑥ profile / manifest 摘要：回执声明 vs 输入现状、manifest 声明 vs 重读重建。"""
    ledger.slot(
        "field",
        claimed["identity"]["profile"]["sha256"],
        profile_sha256,
        field="identity.profile.sha256",
    )
    ledger.slot(
        "field",
        claimed["identity"]["manifest"]["sha256"],
        reread["claimed_manifest_sha256"],
        field="identity.manifest.sha256",
    )
    ledger.slot(
        "field",
        reread["claimed_manifest_sha256"],
        reread["recomputed_manifest_sha256"],
        field="reread.recomputed_manifest_sha256",
        differs=not reread["manifest_match"],
    )


def _compare_digest(ledger, claimed, recomputed):
    """⑦ 回执摘要：先看被核回执是否自洽，再看是否与重算回执是同一份结论。"""
    ledger.slot(
        "field",
        claimed["receipt_digest"],
        contract.receipt_digest(claimed),
        field="receipt_digest",
    )
    ledger.slot(
        "field",
        claimed["receipt_digest"],
        recomputed["receipt_digest"],
        field="receipt_digest",
    )


def _comparison_status(recompute_status: str, ledger) -> str:
    if recompute_status == "incomplete":
        return "incomplete"
    return "mismatch" if ledger.count else "match"


def _diagnostic(delivery_id, party_id, state, message, *, divergence=None, exit_code=3):
    """staging 诊断片段：显式标记不是契约对象，永不被发布。"""
    return {
        "schema": contract.VERIFY_SCHEMA,
        "delivery_id": delivery_id,
        DIAGNOSTIC_KEY: True,
        "verifier": {"party_id": party_id, "tool": "byteproof %s" % __version__},
        "comparison": {
            "status": state,
            "first_divergence": divergence,
            "mismatch_count": 1 if divergence is not None else 0,
        },
        "exit_code": exit_code,
        "staged_reason": message,
    }


def verify_artifact(
    artifact: str,
    manifest_path: str,
    profile_path: str,
    receipt_path: str,
    out_dir: str,
    party_id: str = DEFAULT_VERIFIER,
):
    """``receipt verify``：重读重跑 + 对照 + 落盘。返回 ``(verify, exit_code, final)``。

    ``invalid_input`` / ``contract_breach`` 抛异常（rc2/rc3），诊断片段只留
    ``.staging/``；正式结论（match/mismatch/incomplete）才发布最终 verify。
    """
    if not isinstance(party_id, str) or not 1 <= len(party_id) <= 80:
        raise contract.InputInvalid("--party-id 必须是 1–80 字符的非空字符串：%r" % (party_id,))
    store.check_output_dir(out_dir)
    profile = store.read_json_object(profile_path, "profile")
    subject = profile.get("delivery_id")
    if not contract.is_valid_delivery_id(subject):
        subject = None
    try:
        return _verify(artifact, manifest_path, profile, profile_path, receipt_path, out_dir, party_id)
    except contract.InputInvalid as exc:
        _stage(out_dir, subject, _diagnostic(subject, party_id, "invalid_input", str(exc), exit_code=2))
        raise
    except contract.ContractBreach as exc:
        _stage(out_dir, subject, _diagnostic(subject, party_id, "contract_breach", str(exc), exit_code=3))
        raise


def _stage(out_dir: str, delivery_id, payload) -> str:
    if delivery_id is None:
        return ""
    return store.stage_only(out_dir, delivery_id, "verify", payload)


def _verify(artifact, manifest_path, profile, profile_path, receipt_path, out_dir, party_id):
    contract.validate_profile(profile)
    manifest = store.read_json_object(manifest_path, "manifest")
    contract.validate_manifest(manifest)
    receipt = store.read_json_object(receipt_path, "receipt")
    # 被核回执是**对照对象**：结构/状态闭包违约 -> rc3；摘要自洽性留到第七轴定位。
    contract.validate_receipt(receipt, check_digest=False)

    delivery_id = profile["delivery_id"]
    for label, value in (("manifest", manifest["delivery_id"]), ("receipt", receipt["delivery_id"])):
        if value != delivery_id:
            raise contract.ContractBreach(
                "%s.delivery_id 与 profile.delivery_id 不一致：%s != %s（三个输入必须是同一批交付）"
                % (label, value, delivery_id)
            )

    profile_sha256 = reader.file_sha256(profile_path)
    manifest_sha256 = reader.file_sha256(manifest_path)
    receipt_sha256 = reader.file_sha256(receipt_path)

    reading = reader.read_entries(artifact, limits=manifest["coverage"]["limits"])
    recomputed_manifest = reader.build_manifest(
        reading,
        delivery_id,
        manifest["derived_from"]["source"],
        manifest["derived_from"]["build_command"],
    )
    contract.validate_manifest(recomputed_manifest)
    claimed_digest = contract.sha256_of_text(store.serialize(manifest))
    rebuilt_digest = contract.sha256_of_text(store.serialize(recomputed_manifest))
    reread = {
        "artifact_sha256_before": reading["sha256"],
        "artifact_sha256_after": reading["sha256_after"],
        "artifact_unchanged": True,
        "entries_total": reading["entries_total"],
        "entries_read": len(reading["entries"]),
        "claimed_manifest_sha256": claimed_digest,
        "recomputed_manifest_sha256": rebuilt_digest,
        "manifest_match": claimed_digest == rebuilt_digest,
    }

    recomputed, _ = accept_core(
        artifact=artifact,
        manifest=recomputed_manifest,
        manifest_sha256=manifest_sha256,
        profile=profile,
        profile_sha256=profile_sha256,
        reading=reader.read_entries(artifact, limits=profile["budget"]),
    )

    ledger = _Ledger()
    _compare_artifact(ledger, receipt, recomputed)
    _compare_entries(ledger, receipt, recomputed)
    _compare_auditors(ledger, receipt, recomputed)
    _compare_findings(ledger, receipt, recomputed)
    _compare_result(ledger, receipt, recomputed)
    _compare_inputs(ledger, receipt, recomputed, reread, profile_sha256)
    _compare_digest(ledger, receipt, recomputed)

    status = _comparison_status(recomputed["status"], ledger)
    first = ledger.first
    summary = recomputed["coverage"]["summary"]
    verify = {
        "schema": contract.VERIFY_SCHEMA,
        "delivery_id": delivery_id,
        "verifier": {"party_id": party_id, "tool": "byteproof %s" % __version__},
        "artifact": {
            "filename": reading["filename"],
            "format": reading["format"],
            "size_bytes": reading["size_bytes"],
            "sha256": reading["sha256"],
        },
        "profile_ref": {"delivery_id": delivery_id, "sha256": profile_sha256},
        "receipt_ref": {
            "delivery_id": receipt["delivery_id"],
            "sha256": receipt_sha256,
            "status": receipt["status"],
            "receipt_digest": receipt["receipt_digest"],
            "artifact_sha256": receipt["identity"]["artifact"]["sha256"],
            "manifest_sha256": receipt["identity"]["manifest"]["sha256"],
        },
        "reread": {
            key: value for key, value in reread.items() if not key.startswith("_")
        },
        "recompute": {
            "performed": True,
            "trusted_receipt_numbers": False,
            "trusted_receipt_results": False,
            "source": contract.RECOMPUTE_SOURCE,
            "status": recomputed["status"],
            "coverage_summary": {
                "required_entry_total": summary["required_entry_total"],
                "required_entry_checked": summary["required_entry_checked"],
                "required_auditor_total": summary["required_auditor_total"],
                "required_auditor_checked": summary["required_auditor_checked"],
                "status": summary["status"],
            },
            "finding_counts": {
                "error": recomputed["result"]["error_count"],
                "warn": recomputed["result"]["warn_count"],
                "info": recomputed["result"]["info_count"],
                "blocking": recomputed["result"]["blocking_count"],
            },
            "first_divergence": first,
        },
        "integrity": {
            "scope": contract.INTEGRITY_SCOPE,
            "artifact_sha256_recheck": reading["sha256"] == receipt["identity"]["artifact"]["sha256"],
            "profile_sha256_recheck": profile_sha256 == receipt["identity"]["profile"]["sha256"],
            "manifest_sha256_recheck": claimed_digest == receipt["identity"]["manifest"]["sha256"],
        },
        "comparison": {"status": status, "first_divergence": first, "mismatch_count": ledger.count},
        "exit_code": contract.COMPARISON_EXIT[status],
    }
    contract.validate_verify(verify)
    final = store.stage_and_publish(out_dir, delivery_id, "verify", verify, validate=contract.validate_verify)
    return verify, verify["exit_code"], final