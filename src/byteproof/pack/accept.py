"""``pack accept``（R2.1a）：profile + 真实工件 + manifest -> acceptance-receipt。

**不信任 manifest 的数字**：manifest 只当"待核对的声明"，条目事实一律来自对工件的
重读（:mod:`byteproof.pack.reader`）。manifest 与重读不一致 → 契约违约（rc3），
不产出"看起来通过"的回执。

**artifact-drift 适配层**：只把器官已分类的事实键传给器官
（``zip.mtime`` / ``zip.external_attr`` / ``zip.create_system``）。多传未分类键会在同一
path 生成第二条 ``drift-t12``，触发账本 id 冲突 -> rc3（R2.0 实测缺口）。同 path 同规则的
多条 fact 命中在本层合并为一条 finding（账本 id 唯一性由 :class:`Report` 强制）。

**config-drift 适配层（R2.1c）**：同一个工件内的 ``config/old.json`` / ``config/new.json``
由 :mod:`byteproof.pack.config_pair` 从真实 zip 读字节、做 JSON Pointer 叶子 diff 并标注
值族；影响分类、归一比较与 gate 全部由器官判定。这是**单包配置对**（配置变更包），
不是两份独立交付物的双边对照。

**无 ``--baseline`` 时的比较基准**（文档 §3）：left = manifest 声明的条目事实 + 已核验的
条目字节，right = 重读 observed。因此它只回答"manifest 与实际工件是否一致"，
**不**声称是版本间原始字节 residual；传 ``--baseline`` 才是两份真实工件之间的差异归因。
"""

from __future__ import annotations

from dataclasses import replace
from pathlib import Path

from byteproof import __version__
from byteproof.auditors.artifact_drift import PACK as DRIFT_PACK
from byteproof.auditors.config_drift import PACK as CONFIG_PACK
from byteproof.core.basis import Basis, RuleMissing
from byteproof.core.ledger import ERROR, EXIT_BLOCKED, EXIT_OK, ContractError, Report
from byteproof.pack import config_pair, contract, reader, store

#: R2.1a 接通的器官：容器事实适配器（其余核心 5 的真实工件适配属 R2.1c+）。
DRIFT_ORGAN = "artifact-drift"
ADAPTER_ID = "artifact-drift.container-facts/1"

#: R2.1c 接通的第二个器官：单包内 ``config/old.json`` / ``config/new.json`` 配置对。
CONFIG_ORGAN = "config-drift"
CONFIG_ADAPTER_ID = config_pair.ADAPTER_ID

#: 器官已分类的容器事实键（多传会双 T12 -> 账本 id 冲突 rc3）。
ORGAN_FACT_KEYS = ("zip.mtime", "zip.external_attr", "zip.create_system")

#: 验收政策层的 finding 用这个 organ 名（不是 26 个审计器官之一）。
ACCEPTANCE_ORGAN = "acceptance"

BUDGET_REGIONS = ("entries_over_limit", "entry_over_limit", "total_over_budget")


def _data_dir() -> Path:
    return Path(__file__).resolve().parents[1].joinpath("data")


def shipped_basis_path(organ: str):
    candidate = _data_dir().joinpath("%s.basis.json" % organ)
    return str(candidate) if candidate.is_file() else None


def inspect_artifact(artifact: str, delivery_id: str, out_dir: str, source_label=None, build_command=None):
    """``pack inspect``：真实只读装载 -> manifest（``.staging`` -> 原子发布）。"""
    if not contract.is_valid_delivery_id(delivery_id):
        raise contract.ContractBreach("--delivery-id 非法：%r" % (delivery_id,))
    store.check_output_dir(out_dir)
    reading = reader.read_entries(artifact)
    manifest = reader.build_manifest(reading, delivery_id, source_label, build_command)
    contract.validate_manifest(manifest)
    final = store.stage_and_publish(
        out_dir, delivery_id, "manifest", manifest, validate=contract.validate_manifest
    )
    exit_code = EXIT_OK if manifest["coverage"]["status"] == "complete" else EXIT_BLOCKED
    return manifest, final, exit_code


def accept_artifact(
    artifact: str,
    manifest_path: str,
    profile_path: str,
    out_dir: str,
    baseline=None,
    party: str = "sender",
):
    """``pack accept``：重读工件 -> 必需条目/器官 -> receipt（三态 + 摘要）。"""
    if party not in contract.SIDES:
        raise contract.InputInvalid("--party 只允许 sender/receiver：%r" % (party,))
    profile = store.read_json_object(profile_path, "profile")
    manifest = store.read_json_object(manifest_path, "manifest")
    contract.validate_profile(profile)
    contract.validate_manifest(manifest)
    receipt, digest = accept_core(
        artifact=artifact,
        manifest=manifest,
        manifest_sha256=reader.file_sha256(manifest_path),
        profile=profile,
        profile_sha256=reader.file_sha256(profile_path),
        baseline=baseline,
        party=party,
    )
    return receipt, receipt["exit_code"], digest


def accept_core(
    *,
    artifact: str,
    manifest: dict,
    manifest_sha256: str,
    profile: dict,
    profile_sha256: str,
    baseline=None,
    party: str = "sender",
    reading=None,
):
    """纯重算核心（``pack accept`` 与 ``receipt verify`` 共用）：读/复用重读 → 回执。

    调用方负责读文件、校验 manifest/profile，并给出两者的**文件 sha256**
    （回执 identity 用它）。``reading`` 给了就直接用这次重读结果（``receipt verify``
    复用同一份重读事实，保证"重算数值来自重读"）；不给则本函数自己
    ``reader.read_entries``。

    契约不变：manifest 只当"待核对的声明"，条目事实一律来自重读；manifest 与重读
    不一致即契约违约（``pack accept`` 的对外语义由 :func:`accept_artifact` 保持）。
    """
    if party not in contract.SIDES:
        raise contract.InputInvalid("--party 只允许 sender/receiver：%r" % (party,))
    if manifest["delivery_id"] != profile["delivery_id"]:
        raise contract.ContractBreach(
            "manifest.delivery_id 与 profile.delivery_id 不一致：%s != %s"
            % (manifest["delivery_id"], profile["delivery_id"])
        )
    fmt = profile["scope"]["artifact_format"]
    if manifest["artifact"]["format"] != fmt:
        raise contract.ContractBreach(
            "manifest 与 profile 的 artifact_format 不一致：%s != %s"
            % (manifest["artifact"]["format"], fmt)
        )

    source = Path(artifact)
    if not source.is_file():
        raise contract.InputInvalid("工件不存在或不是文件：%s" % artifact)
    if reading is None:
        observed_sha = reader.file_sha256(str(source))
        observed_size = source.stat().st_size
    else:
        observed_sha = reading["sha256"]
        observed_size = reading["size_bytes"]
    if observed_sha != manifest["artifact"]["sha256"]:
        raise contract.ContractBreach(
            "工件整件 sha256 与 manifest 不一致（identity 违约）：%s != %s"
            % (observed_sha, manifest["artifact"]["sha256"])
        )
    if observed_size != manifest["artifact"]["size_bytes"]:
        raise contract.ContractBreach(
            "工件整件字节数与 manifest 不一致：%d != %d" % (observed_size, manifest["artifact"]["size_bytes"])
        )

    incomplete_reasons = []
    blocking_reasons = []

    def add(reason_list, reason):
        if reason not in reason_list:
            reason_list.append(reason)

    if manifest["coverage"]["status"] != "complete":
        add(incomplete_reasons, "manifest_incomplete")

    reader_ready = fmt in reader.SUPPORTED_FORMATS
    observed = None
    baseline_reading = None
    if reader_ready:
        # reading 给了就复用调用方那次重读（receipt verify 与它自己的 reread 是同一份事实）。
        observed = reading if reading is not None else reader.read_entries(str(source), limits=profile["budget"])
        if observed["format"] != fmt:
            raise contract.ContractBreach(
                "工件容器格式与 profile 不一致：文件名判定 %s，profile=%s" % (observed["format"], fmt)
            )
        for region in observed["unread_regions"] + observed["unsupported"]:
            add(incomplete_reasons, "budget_exceeded" if region["kind"] in BUDGET_REGIONS else "unsupported_region")
        if baseline is not None:
            baseline_reading = reader.read_entries(str(baseline), limits=profile["budget"])
            if baseline_reading["format"] != fmt:
                raise contract.InputInvalid(
                    "--baseline 容器格式与 profile 不一致：%s != %s" % (baseline_reading["format"], fmt)
                )
            baseline_regions = baseline_reading["unread_regions"] + baseline_reading["unsupported"]
            if baseline_regions:
                add(incomplete_reasons, "unsupported_region")
    else:
        add(incomplete_reasons, "reader_missing")

    manifest_by_path = {entry["path"]: entry for entry in manifest["entries"]}
    observed_by_path = {entry["path"]: entry for entry in observed["entries"]} if observed else {}
    observed_complete = observed is not None and observed["coverage_status"] == "complete"
    if observed_complete:
        if set(manifest_by_path) != set(observed_by_path):
            raise contract.ContractBreach(
                "manifest 条目集合与重读不一致（manifest 不是本工件的读取结果）"
            )
        for path, entry in observed_by_path.items():
            claimed = manifest_by_path[path]
            if claimed["sha256"] != entry["sha256"]:
                raise contract.ContractBreach(
                    "manifest 条目 %s 的 sha256 与重读不一致（不得信任 manifest 数字）" % path
                )
            if claimed["size_bytes"] != entry["size_bytes"]:
                raise contract.ContractBreach("manifest 条目 %s 的 size_bytes 与重读不一致" % path)
    entries_ready = (
        reader_ready
        and manifest["coverage"]["status"] == "complete"
        and observed_complete
        and (
            baseline is None
            or (baseline_reading is not None and not (baseline_reading["unread_regions"] or baseline_reading["unsupported"]))
        )
    )

    def make_entry_id(path: str) -> str:
        return "%s:%s!/%s" % (fmt, observed_sha, path)

    findings = []
    coverage_entries = []
    for required in profile["scope"]["required_entries"]:
        path = required["path"]
        expected = required["sha256"]
        if not entries_ready:
            coverage_entries.append(
                {"path": path, "expected_sha256": expected, "observed_sha256": None, "status": "not_checked"}
            )
            add(incomplete_reasons, "required_entry_unchecked")
            continue
        entry = observed_by_path.get(path)
        if entry is None:
            coverage_entries.append(
                {"path": path, "expected_sha256": expected, "observed_sha256": None, "status": "missing"}
            )
            add(blocking_reasons, "required_entry_missing")
            findings.append(
                _acceptance_finding(
                    "required-entry-missing",
                    path,
                    None,
                    "path",
                    {"expected_sha256": expected, "reason": "必需条目在工件中不存在"},
                )
            )
        elif entry["sha256"] != expected:
            coverage_entries.append(
                {
                    "path": path,
                    "expected_sha256": expected,
                    "observed_sha256": entry["sha256"],
                    "status": "hash_mismatch",
                }
            )
            add(blocking_reasons, "required_entry_hash_mismatch")
            findings.append(
                _acceptance_finding(
                    "required-entry-hash-mismatch",
                    path,
                    make_entry_id(path),
                    "sha256",
                    {"expected_sha256": expected, "observed_sha256": entry["sha256"]},
                )
            )
        else:
            coverage_entries.append(
                {"path": path, "expected_sha256": expected, "observed_sha256": expected, "status": "checked"}
            )

    auditors = []
    for required in profile["scope"]["required_auditors"]:
        auditors.append(
            _evaluate_auditor(
                required,
                entries_ready=entries_ready,
                reader_ready=reader_ready,
                manifest=manifest,
                observed=observed,
                baseline_reading=baseline_reading,
                profile=profile,
                artifact_path=str(source),
                artifact_name=source.name,
                artifact_sha=observed_sha,
                findings=findings,
                blocking_reasons=blocking_reasons,
                incomplete_reasons=incomplete_reasons,
                add=add,
            )
        )
    for optional in profile["scope"].get("optional_auditors", []):
        auditors.append(
            {
                "organ": optional["organ"],
                "version": optional["version"],
                "required": False,
                "status": "not_required",
                "records": 0,
                "notes": ["optional_auditors 未在本批调用，不进入验收分母"],
            }
        )

    findings.sort(key=lambda item: item["finding_id"])
    counts = {severity: 0 for severity in contract.SEVERITIES}
    for finding in findings:
        counts[finding["severity"]] += 1
    blocking_count = sum(1 for finding in findings if finding["blocking"])

    checked_entries = sum(1 for item in coverage_entries if item["status"] == "checked")
    required_auditors = [item for item in auditors if item["required"]]
    checked_auditors = sum(1 for item in required_auditors if item["status"] == "checked")
    coverage_status = (
        "complete"
        if manifest["coverage"]["status"] == "complete"
        and checked_entries == len(coverage_entries)
        and checked_auditors == len(required_auditors)
        else "incomplete"
    )
    coverage = {
        "manifest_status": manifest["coverage"]["status"],
        "required_entries": coverage_entries,
        "auditors": auditors,
        "summary": {
            "required_entry_total": len(coverage_entries),
            "required_entry_checked": checked_entries,
            "required_auditor_total": len(required_auditors),
            "required_auditor_checked": checked_auditors,
            "status": coverage_status,
        },
    }

    if incomplete_reasons:
        status = "incomplete"
    elif blocking_reasons:
        status = "rejected"
    else:
        status = "accepted"

    identity = {
        "artifact": {
            "filename": source.name,
            "format": fmt,
            "size_bytes": observed_size,
            "sha256": observed_sha,
        },
        "profile": {"delivery_id": profile["delivery_id"], "sha256": profile_sha256},
        "manifest": {
            "delivery_id": manifest["delivery_id"],
            "sha256": manifest_sha256,
            "status": manifest["coverage"]["status"],
        },
    }
    tool = "byteproof %s" % __version__
    parties = {
        "sender": {"party_id": "sender", "tool": tool},
        "receiver": {"party_id": "receiver", "tool": tool},
    }
    receipt = {
        "schema": contract.RECEIPT_SCHEMA,
        "delivery_id": profile["delivery_id"],
        "status": status,
        "identity": identity,
        "parties": parties,
        "party": {"side": party, "party_id": party, "tool": tool},
        "coverage": coverage,
        "findings": findings,
        "result": {
            "error_count": counts["error"],
            "warn_count": counts["warn"],
            "info_count": counts["info"],
            "blocking_count": blocking_count,
            "blocking_reasons": sorted(blocking_reasons),
            "incomplete_reasons": sorted(incomplete_reasons),
            "summary": _summary_text(status, coverage, counts, blocking_reasons, incomplete_reasons),
        },
        "comparison": {
            "counterpart": {"side": "receiver" if party == "sender" else "sender", "receipt_digest": "0" * 64, "status": status},
            "agreement": "not_compared",
            "first_divergence": None,
        },
        "exit_code": EXIT_OK if status == "accepted" else EXIT_BLOCKED,
    }
    digest = contract.receipt_digest(receipt)
    receipt["receipt_digest"] = digest
    # 未读对侧回执：counterpart 以本侧摘要占位并显式标 agreement=not_compared，
    # 不冒充"已经比对过"（真正的对照属 receipt verify / R2.1b）。
    receipt["comparison"]["counterpart"]["receipt_digest"] = digest
    contract.validate_receipt(receipt)
    return receipt, digest


def accept_and_write(
    artifact: str,
    manifest_path: str,
    profile_path: str,
    out_dir: str,
    baseline=None,
    party: str = "sender",
):
    receipt, exit_code, digest = accept_artifact(
        artifact, manifest_path, profile_path, out_dir, baseline=baseline, party=party
    )
    store.check_output_dir(out_dir)
    final = store.stage_and_publish(
        out_dir, receipt["delivery_id"], "receipt", receipt, validate=contract.validate_receipt
    )
    return receipt, exit_code, digest, final


def _summary_text(status: str, coverage: dict, counts: dict, blocking_reasons, incomplete_reasons) -> str:
    summary = coverage["summary"]
    head = "必需条目 %d/%d、必需器官 %d/%d" % (
        summary["required_entry_checked"],
        summary["required_entry_total"],
        summary["required_auditor_checked"],
        summary["required_auditor_total"],
    )
    tail = "findings error=%d warn=%d info=%d" % (counts["error"], counts["warn"], counts["info"])
    if status == "accepted":
        return "accepted：%s，%s" % (head, tail)
    if status == "rejected":
        return "rejected：%s；阻断原因 %s；%s" % (head, ",".join(blocking_reasons), tail)
    return "incomplete：%s；未检原因 %s" % (head, ",".join(incomplete_reasons))


def _acceptance_finding(rule_id: str, path: str, entry_id_value, field: str, evidence: dict) -> dict:
    location = {"path": path, "field": field}
    if entry_id_value:
        location["entry_id"] = entry_id_value
    return {
        "finding_id": "%s:%s@%s" % (ACCEPTANCE_ORGAN, rule_id, path),
        "organ": ACCEPTANCE_ORGAN,
        "rule_id": rule_id,
        "severity": "error",
        "blocking": True,
        "location": location,
        "evidence": dict(evidence),
    }


def _evaluate_auditor(
    required: dict,
    *,
    entries_ready: bool,
    reader_ready: bool,
    manifest: dict,
    observed,
    baseline_reading,
    profile: dict,
    artifact_path: str,
    artifact_name: str,
    artifact_sha: str,
    findings: list,
    blocking_reasons: list,
    incomplete_reasons: list,
    add,
) -> dict:
    organ = required["organ"]
    block = {
        "organ": organ,
        "version": required["version"],
        "required": True,
        "status": "not_checked",
        "records": 0,
        "notes": [],
    }
    if not reader_ready:
        block["status"] = "missing_reader"
        block["notes"].append("读取器不可用（本批只支持 wheel/zip）")
        add(incomplete_reasons, "required_auditor_missing_reader")
        return block
    if not entries_ready:
        block["notes"].append("覆盖不完整或必需条目未检，必需器官未执行")
        add(incomplete_reasons, "required_auditor_unchecked")
        return block
    if organ == DRIFT_ORGAN:
        return _evaluate_artifact_drift(
            required,
            block=block,
            manifest=manifest,
            observed=observed,
            baseline_reading=baseline_reading,
            profile=profile,
            artifact_name=artifact_name,
            artifact_sha=artifact_sha,
            findings=findings,
            blocking_reasons=blocking_reasons,
            incomplete_reasons=incomplete_reasons,
            add=add,
        )
    if organ == CONFIG_ORGAN:
        return _evaluate_config_drift(
            required,
            block=block,
            artifact_path=artifact_path,
            observed=observed,
            baseline_reading=baseline_reading,
            artifact_name=artifact_name,
            artifact_sha=artifact_sha,
            findings=findings,
            blocking_reasons=blocking_reasons,
            incomplete_reasons=incomplete_reasons,
            add=add,
        )
    block["status"] = "missing_reader"
    block["notes"].append(
        "本批未实现 %s 的真实工件适配器（R2.1c 只接通 %s/%s；其余核心适配属 R2.1d+）"
        % (organ, DRIFT_ORGAN, CONFIG_ORGAN)
    )
    add(incomplete_reasons, "required_auditor_missing_reader")
    return block


def _prepare_organ(required: dict, pack, organ: str, adapter_id: str, block: dict, add, incomplete_reasons):
    """版本 / 适配器 / 规则包 / ``required_checks`` 四项前置；失败填 ``block`` 并返回 ``None``。"""
    if required["version"] != str(pack.version):
        block["status"] = "missing_reader"
        block["notes"].append(
            "器官版本不符：profile=%s 本机=%s" % (required["version"], pack.version)
        )
        add(incomplete_reasons, "required_auditor_missing_reader")
        return None
    if required["input_adapter"] != adapter_id:
        block["status"] = "missing_reader"
        block["notes"].append("未知 input_adapter：%s（本批支持 %s）" % (required["input_adapter"], adapter_id))
        add(incomplete_reasons, "required_auditor_missing_reader")
        return None
    basis_path = shipped_basis_path(organ)
    if basis_path is None:
        raise contract.ContractBreach("随包规则包缺失：%s.basis.json" % organ)
    basis = Basis.from_json(basis_path)
    missing_checks = sorted(set(required["required_checks"]) - set(basis.rule_ids()))
    if missing_checks:
        block["status"] = "missing_reader"
        block["notes"].append("required_checks 不在器官规则表：%s" % ", ".join(missing_checks))
        add(incomplete_reasons, "required_auditor_missing_reader")
        return None
    return basis


def _evaluate_artifact_drift(
    required: dict,
    *,
    block: dict,
    manifest: dict,
    observed,
    baseline_reading,
    profile: dict,
    artifact_name: str,
    artifact_sha: str,
    findings: list,
    blocking_reasons: list,
    incomplete_reasons: list,
    add,
) -> dict:
    basis = _prepare_organ(required, DRIFT_PACK, DRIFT_ORGAN, ADAPTER_ID, block, add, incomplete_reasons)
    if basis is None:
        return block

    baseline_mode = baseline_reading is not None
    if baseline_mode:
        left_entries = _organ_entries(baseline_reading["entries"], facts_source=None)
    else:
        manifest_facts = {entry["path"]: entry["facts"] for entry in manifest["entries"]}
        left_entries = _organ_entries(observed["entries"], facts_source=manifest_facts)
    right_entries = _organ_entries(observed["entries"], facts_source=None)
    subject = {
        "left": {"entries": left_entries},
        "right": {"entries": right_entries},
        "params": {"budget": list(profile["allowances"]["budget"])},
    }
    try:
        records = _merge_records(list(DRIFT_PACK.evaluate(subject, basis)))
        report = Report(
            product="byteproof",
            organ=DRIFT_ORGAN,
            organ_version=str(DRIFT_PACK.version),
            subject=artifact_name,
            records=tuple(records),
        )
    except (ContractError, RuleMissing, ValueError) as exc:
        block["status"] = "failed"
        block["notes"].append("器官执行失败：%s: %s" % (type(exc).__name__, exc))
        add(blocking_reasons, "required_auditor_failed")
        return block

    observed_paths = {entry["path"] for entry in observed["entries"]}
    for record in report.records:
        findings.append(_finding_from_record(record, profile["scope"]["artifact_format"], artifact_sha, observed_paths))
        if record.verdict == contract.SEVERITIES[0]:
            add(blocking_reasons, "error_finding")
    block["status"] = "checked"
    block["records"] = len(report.records)
    if baseline_mode:
        block["notes"].append("比较基准=--baseline 工件（两份真实工件之间的差异归因）")
    else:
        block["notes"].append("无 --baseline：比较基准=manifest 声明的事实 + 已核验条目字节")
    return block


def _evaluate_config_drift(
    required: dict,
    *,
    block: dict,
    artifact_path: str,
    observed,
    baseline_reading,
    artifact_name: str,
    artifact_sha: str,
    findings: list,
    blocking_reasons: list,
    incomplete_reasons: list,
    add,
) -> dict:
    """单包配置对：真实 zip 两个成员 -> 器官输入 -> findings。

    适配器的输入错误（JSON 非法 / 非对象 / 非 UTF-8）是**输入不合法**（rc2），
    不在下面那个 ``(ContractError, RuleMissing, ValueError)`` 兜底里被降级成 organ failed；
    成员缺失 -> ``missing_reader`` + incomplete（不得 accepted）。
    """
    basis = _prepare_organ(required, CONFIG_PACK, CONFIG_ORGAN, CONFIG_ADAPTER_ID, block, add, incomplete_reasons)
    if basis is None:
        return block
    try:
        subject = config_pair.build_subject(artifact_path, observed)
    except config_pair.MemberMissing as exc:
        block["status"] = "missing_reader"
        block["notes"].append("适配器缺配置对成员：%s 不在工件中（或不是普通文件）" % exc.member)
        add(incomplete_reasons, "required_auditor_missing_reader")
        return block
    try:
        records = CONFIG_PACK.evaluate(subject, basis)
        report = Report(
            product="byteproof",
            organ=CONFIG_ORGAN,
            organ_version=str(CONFIG_PACK.version),
            subject=artifact_name,
            records=tuple(records),
        )
    except (ContractError, RuleMissing, ValueError) as exc:
        block["status"] = "failed"
        block["notes"].append("器官执行失败：%s: %s" % (type(exc).__name__, exc))
        add(blocking_reasons, "required_auditor_failed")
        return block

    observed_paths = {entry["path"] for entry in observed["entries"]}
    for record in report.records:
        findings.append(_config_finding(record, observed["format"], artifact_sha, observed_paths))
        if record.verdict == contract.SEVERITIES[0]:
            add(blocking_reasons, "error_finding")
    block["status"] = "checked"
    block["records"] = len(report.records)
    block["notes"].append(
        "单包配置对：%s vs %s（真实 zip 条目 + JSON Pointer 叶子 diff；params 默认 {}）"
        % (config_pair.OLD_MEMBER, config_pair.NEW_MEMBER)
    )
    if baseline_reading is not None:
        block["notes"].append("config-drift 是单包内配置对：--baseline 不参与本器官判定")
    return block


def _config_finding(record, fmt: str, artifact_sha: str, observed_paths) -> dict:
    """器官记录 -> receipt finding：location 指向成员文件 + JSON Pointer。"""
    pointer = record.path if record.path and record.path != "<summary>" else ""
    kind = record.evidence.get("kind")
    if pointer:
        member = config_pair.OLD_MEMBER if kind == "removed" else config_pair.NEW_MEMBER
        anchor = "%s#%s" % (member, pointer)
        location = {"path": anchor, "field": _last_pointer_segment(pointer)}
    else:
        member = config_pair.NEW_MEMBER
        anchor = "<summary>"
        location = {"path": member, "field": "summary"}
    if member in observed_paths:
        location["entry_id"] = "%s:%s!/%s" % (fmt, artifact_sha, member)
    evidence = dict(record.evidence)
    evidence["message"] = record.message
    evidence["basis_ref"] = record.basis.as_dict() if record.basis is not None else None
    evidence["pair"] = {"old": config_pair.OLD_MEMBER, "new": config_pair.NEW_MEMBER}
    return {
        "finding_id": "%s:%s@%s" % (CONFIG_ORGAN, record.rule_id, anchor),
        "organ": CONFIG_ORGAN,
        "rule_id": record.rule_id,
        "severity": record.verdict,
        "blocking": record.verdict == contract.SEVERITIES[0],
        "location": location,
        "evidence": evidence,
    }


def _last_pointer_segment(pointer: str) -> str:
    index = pointer.rfind("/")
    segment = pointer if index < 0 else pointer[index + 1 :]
    return segment or "content"


def _organ_fact_value(key: str, value) -> str:
    """把 manifest/读取器里的事实值转成器官可解析的字符串。

    ``attribute.classify_fact`` 对 ``zip.external_attr`` 用 ``int(value)`` 取权限位：
    hex 字符串（R2.0 manifest 的 ``"81b60000"`` 形态）会 ``ValueError`` -> 0，
    于是任何 external_attr 差异都被误判成 T12。适配层在这里统一成十进制字符串。
    """
    if key == "zip.external_attr":
        if isinstance(value, bool):
            return str(int(value))
        if isinstance(value, int):
            return str(value)
        text = str(value)
        try:
            return str(int(text, 16))
        except ValueError:
            return text
    return str(value)


def _organ_entries(entries, facts_source):
    rows = []
    for entry in entries:
        source = entry["facts"] if facts_source is None else facts_source.get(entry["path"], {})
        facts = {}
        for key in ORGAN_FACT_KEYS:
            if key in source:
                facts[key] = _organ_fact_value(key, source[key])
        rows.append(
            {
                "path": entry["path"],
                "kind": entry["kind"],
                "index": entry["index"],
                "data": entry["data"],
                "facts": facts,
            }
        )
    return rows


def _merge_records(records):
    """同 path 同 rule 的多 fact 命中合并（账本 id 必须唯一）。"""
    order = []
    by_id = {}
    for record in records:
        if record.id in by_id:
            previous = by_id[record.id]
            evidence = dict(previous.evidence)
            merged = list(evidence.get("merged_keys") or [])
            for candidate in (previous.evidence.get("key"), record.evidence.get("key")):
                if candidate and candidate not in merged:
                    merged.append(candidate)
            evidence["merged_keys"] = sorted(merged)
            by_id[record.id] = replace(previous, evidence=evidence)
        else:
            by_id[record.id] = record
            order.append(record.id)
    return [by_id[key] for key in order]


def _finding_from_record(record, fmt: str, artifact_sha: str, observed_paths) -> dict:
    path = record.path
    key = record.evidence.get("key")
    if path and path != "<tree>":
        location = {"path": path}
        if path in observed_paths:
            location["entry_id"] = "%s:%s!/%s" % (fmt, artifact_sha, path)
        location["field"] = key if isinstance(key, str) and key else "content"
        anchor = path
    else:
        location = {"field": key if isinstance(key, str) and key else "tree"}
        anchor = "<tree>"
    evidence = dict(record.evidence)
    evidence["message"] = record.message
    evidence["basis_ref"] = record.basis.as_dict() if record.basis is not None else None
    return {
        "finding_id": "%s:%s@%s" % (DRIFT_ORGAN, record.rule_id, anchor),
        "organ": DRIFT_ORGAN,
        "rule_id": record.rule_id,
        "severity": record.verdict,
        "blocking": record.verdict == contract.SEVERITIES[0],
        "location": location,
        "evidence": evidence,
    }