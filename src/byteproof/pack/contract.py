"""R2 验收对象契约层（R2.1a）：manifest / profile / receipt 的运行期校验。

四份 JSON Schema（``docs/schemas/``）是对象形状的唯一真值；本模块在运行期按同一组
硬约束逐项校验（标准库实现，零第三方依赖），**不复制 schema 文件、不改 schema**。
schema 只能部分表达的状态闭包（``accepted`` 不得与 ``incomplete`` / ``error`` 并存、
摘要必须自洽等）也在这里拒绝。

两类失败分开（与 ``docs/r2-byteproof-contract.md`` §7 对应）：

* :class:`InputInvalid` —— 文件缺失、JSON 非法、必填键缺失、类型错（退出码 2）；
* :class:`ContractBreach` —— const/enum/pattern 违约、对象间身份矛盾、状态闭包违约（退出码 3）。

落盘规则（``.staging/`` -> 原子替换、四类后缀）在 :mod:`byteproof.pack.store`。
"""

from __future__ import annotations

import hashlib
import json
import re
from typing import Iterable, Mapping

#: 四类对象的 schema 常量。
MANIFEST_SCHEMA = "byteproof.r2.manifest/1"
PROFILE_SCHEMA = "byteproof.r2.profile/1"
RECEIPT_SCHEMA = "byteproof.r2.receipt/1"
VERIFY_SCHEMA = "byteproof.r2.verify/1"

#: 四类结论文件后缀。
KINDS = ("manifest", "profile", "receipt", "verify")
IMPLEMENTED_KINDS = ("manifest", "receipt", "verify")

STAGING_DIR = ".staging"

FORMATS = ("wheel", "zip", "tar", "tar.gz")
STATUSES = ("accepted", "rejected", "incomplete")
SEVERITIES = ("error", "warn", "info")
ENTRY_STATUSES = ("checked", "missing", "hash_mismatch", "not_checked")
AUDITOR_STATUSES = ("checked", "not_checked", "missing_reader", "failed", "not_required")
AGREEMENTS = ("same", "different", "not_compared")
SIDES = ("sender", "receiver")
MANIFEST_STATUSES = ("complete", "incomplete")
ENTRY_KINDS = ("file", "dir", "symlink")
BLOCKING_REASONS = frozenset(
    (
        "error_finding",
        "required_entry_missing",
        "required_entry_hash_mismatch",
        "required_auditor_failed",
    )
)
INCOMPLETE_REASONS = frozenset(
    (
        "manifest_incomplete",
        "reader_missing",
        "required_entry_missing",
        "required_entry_hash_mismatch",
        "required_entry_unchecked",
        "required_auditor_unchecked",
        "required_auditor_missing_reader",
        "required_auditor_failed",
        "unsupported_region",
        "budget_exceeded",
    )
)
DIVERGENCE_KINDS = ("artifact_sha256", "entry_hash", "coverage", "finding", "status", "field")

#: ``receipt verify`` 的五态对照结论（与 receipt-verify schema 的 enum 逐项一致）。
COMPARISONS = ("match", "mismatch", "incomplete", "invalid_input", "contract_breach")

#: 对照结论 -> 聚合退出码（契约 §6/§7）：只有 match 是 0，两种 incomplete 面都是 1。
COMPARISON_EXIT = {"match": 0, "mismatch": 1, "incomplete": 1, "invalid_input": 2, "contract_breach": 3}

#: ``recompute.source`` 常量：只以真实工件 + profile 为语义输入。
RECOMPUTE_SOURCE = "artifact+profile"

#: ``integrity.scope`` 常量：只回答字节/输入摘要，不回答 correctness。
INTEGRITY_SCOPE = "artifact_and_inputs"

#: profile ``allowances.metadata_facts[].fact`` 白名单（与 schema enum 逐项一致）。
METADATA_FACT_KEYS = (
    "zip.mtime",
    "zip.external_attr",
    "zip.create_system",
    "tar.mtime",
    "tar.uid",
    "tar.gid",
    "tar.uname",
    "tar.gname",
    "tar.mode",
    "gzip.mtime",
    "gzip.xfl",
    "gzip.os",
    "raw_header_sha256",
    "elf.comment",
    "elf.producer",
    "elf.build_id",
    "elf.comp_dir",
)
METADATA_CLASSES = ("T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10", "T11")

#: 顶层必填键（与三份 schema 的 ``required`` 逐项一致；tests 会做机械对账）。
MANIFEST_REQUIRED = (
    "schema",
    "delivery_id",
    "real_artifact",
    "derived_from",
    "artifact",
    "reader",
    "format_facts",
    "coverage",
    "entries",
)
PROFILE_REQUIRED = (
    "schema",
    "delivery_id",
    "policy",
    "scope",
    "allowances",
    "coverage_policy",
    "budget",
)
RECEIPT_REQUIRED = (
    "schema",
    "delivery_id",
    "status",
    "identity",
    "parties",
    "party",
    "coverage",
    "findings",
    "result",
    "receipt_digest",
    "comparison",
    "exit_code",
)
VERIFY_REQUIRED = (
    "schema",
    "delivery_id",
    "verifier",
    "artifact",
    "profile_ref",
    "receipt_ref",
    "reread",
    "recompute",
    "integrity",
    "comparison",
    "exit_code",
)

SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
ENTRY_PATH_RE = re.compile(r"^(?!/)(?!.*:)(?!.*\\)[^\u0000]+$")
FILE_NAME_RE = re.compile(r"^[^\\/:*?\"<>|]+$")
DELIVERY_ID_RE = re.compile(
    r"^(?![Cc][Oo][Nn](?:$|[.]))(?![Pp][Rr][Nn](?:$|[.]))(?![Aa][Uu][Xx](?:$|[.]))"
    r"(?![Nn][Uu][Ll](?:$|[.]))(?![Cc][Oo][Mm][1-9](?:$|[.]))(?![Ll][Pp][Tt][1-9](?:$|[.]))"
    r"(?!.*[.]$)[A-Za-z0-9][A-Za-z0-9._-]*$"
)
ORGAN_RE = re.compile(r"^[a-z][a-z0-9-]*$")
RULE_RE = ORGAN_RE
READER_ID_RE = re.compile(r"^[a-z][a-z0-9.-]+$")
FINDING_ID_RE = re.compile(r"^[a-z][a-z0-9-]*:[a-z][a-z0-9-]*@.+$")
ENTRY_ID_RE = re.compile(r"^(wheel|zip|tar|tar[.]gz):[0-9a-f]{64}!/[^:\\]+$")
OUTPUT_NAME_RE = re.compile(
    r"^(?P<id>[A-Za-z0-9][A-Za-z0-9._-]*)\.(?P<kind>manifest|profile|receipt|verify)\.json$"
)
#: 本机绝对路径形态：盘符、UNC、UNIX 根、常见家目录前缀。
LOCAL_PATH_RE = re.compile(r"^(?:[A-Za-z]:[\\/]|\\\\|/)|(?:/home/|/Users/|/tmp/|/mnt/|/root/)")


class InputInvalid(ValueError):
    """输入不合法（退出码 2）。"""


class ContractBreach(Exception):
    """契约违约（退出码 3）。"""


# ── 基础断言 ────────────────────────────────────────────────────────────────
def _breach(message: str):
    raise ContractBreach(message)


def is_sha256(value) -> bool:
    return isinstance(value, str) and bool(SHA256_RE.match(value))


def is_valid_delivery_id(value) -> bool:
    return isinstance(value, str) and 1 <= len(value) <= 64 and bool(DELIVERY_ID_RE.match(value))


def is_valid_entry_path(value) -> bool:
    return isinstance(value, str) and 1 <= len(value) <= 1024 and bool(ENTRY_PATH_RE.match(value))


def _need_keys(obj, where: str, required: Iterable[str], error=InputInvalid):
    if not isinstance(obj, dict):
        raise error("%s 必须是 JSON 对象" % where)
    missing = [key for key in required if key not in obj]
    if missing:
        raise error("%s 缺必填字段：%s" % (where, ", ".join(missing)))


def _no_extra_keys(obj, where: str, allowed: Iterable[str]):
    extra = sorted(set(obj) - set(allowed))
    if extra:
        _breach("%s 含未声明字段：%s" % (where, ", ".join(extra)))


def _need_object(value, where: str, error=ContractBreach):
    if not isinstance(value, dict):
        raise error("%s 必须是 JSON 对象" % where)
    return value


def _need_list(value, where: str, minimum: int = 0, error=ContractBreach):
    if not isinstance(value, list):
        raise error("%s 必须是数组" % where)
    if len(value) < minimum:
        raise error("%s 至少需要 %d 项" % (where, minimum))
    return value


def _need_str(value, where: str, minimum: int = 1, maximum: int = 400, error=ContractBreach):
    if not isinstance(value, str):
        raise error("%s 必须是字符串" % where)
    if not (minimum <= len(value) <= maximum):
        raise error("%s 长度必须是 %d–%d（实际 %d）" % (where, minimum, maximum, len(value)))
    return value


def _need_int(value, where: str, minimum: int = 0, error=ContractBreach):
    if not isinstance(value, int) or isinstance(value, bool):
        raise error("%s 必须是整数" % where)
    if value < minimum:
        raise error("%s 不得小于 %d（实际 %d）" % (where, minimum, value))
    return value


def _need_enum(value, where: str, allowed: Iterable[str], error=ContractBreach):
    if value not in allowed:
        raise error("%s 取值非法：%r（允许 %s）" % (where, value, "/".join(allowed)))
    return value


def _need_const(value, where: str, expected, error=ContractBreach):
    if value != expected:
        raise error("%s 必须是 %r（实际 %r）" % (where, expected, value))
    return value


def _need_sha(value, where: str, error=ContractBreach):
    if not is_sha256(value):
        raise error("%s 必须是 64 位小写十六进制 sha256（实际 %r）" % (where, value))
    return value


def _need_delivery_id(value, where: str):
    if not is_valid_delivery_id(value):
        _breach(
            "%s 不是合法 delivery_id（1–64 位 [A-Za-z0-9._-]，不得含冒号，"
            "不得是 Windows 保留设备名 CON/PRN/AUX/NUL/COM1-9/LPT1-9 及其扩展名形态）：%r"
            % (where, value)
        )
    return value


def assert_no_local_path(value: str, where: str):
    """``derived_from`` 的只写仓内相对身份：出现本机绝对路径即契约违约。"""
    if LOCAL_PATH_RE.search(value):
        _breach("%s 含本机绝对路径形态，应写仓内相对身份/标签：%r" % (where, value))


# ── artifact-manifest ──────────────────────────────────────────────────────
def validate_manifest(manifest) -> dict:
    _need_keys(manifest, "manifest", MANIFEST_REQUIRED)
    _no_extra_keys(manifest, "manifest", MANIFEST_REQUIRED)
    _need_const(manifest["schema"], "manifest.schema", MANIFEST_SCHEMA)
    _need_delivery_id(manifest["delivery_id"], "manifest.delivery_id")
    if not isinstance(manifest["real_artifact"], bool):
        _breach("manifest.real_artifact 必须是布尔")
    _need_const(manifest["real_artifact"], "manifest.real_artifact", True)

    derived = _need_object(manifest["derived_from"], "manifest.derived_from")
    _need_keys(derived, "manifest.derived_from", ("source", "build_command", "wheel_filename"))
    _no_extra_keys(derived, "manifest.derived_from", ("source", "build_command", "wheel_filename"))
    _need_str(derived["source"], "manifest.derived_from.source", maximum=400)
    _need_str(derived["build_command"], "manifest.derived_from.build_command", maximum=400)
    _need_str(derived["wheel_filename"], "manifest.derived_from.wheel_filename", maximum=255)
    if not FILE_NAME_RE.match(derived["wheel_filename"]):
        _breach("manifest.derived_from.wheel_filename 不得含路径分隔符或盘符冒号")
    for key in ("source", "build_command", "wheel_filename"):
        assert_no_local_path(derived[key], "manifest.derived_from.%s" % key)

    artifact = _need_object(manifest["artifact"], "manifest.artifact")
    _need_keys(artifact, "manifest.artifact", ("filename", "format", "size_bytes", "sha256"))
    _no_extra_keys(artifact, "manifest.artifact", ("filename", "format", "size_bytes", "sha256"))
    _need_str(artifact["filename"], "manifest.artifact.filename", maximum=255)
    if not FILE_NAME_RE.match(artifact["filename"]):
        _breach("manifest.artifact.filename 不得含路径分隔符")
    _need_enum(artifact["format"], "manifest.artifact.format", FORMATS)
    _need_int(artifact["size_bytes"], "manifest.artifact.size_bytes", minimum=1)
    _need_sha(artifact["sha256"], "manifest.artifact.sha256")

    reader = _need_object(manifest["reader"], "manifest.reader")
    reader_keys = (
        "id",
        "version",
        "implementation",
        "mode",
        "artifact_sha256_before",
        "artifact_sha256_after",
        "artifact_unchanged",
    )
    _need_keys(reader, "manifest.reader", reader_keys)
    _no_extra_keys(reader, "manifest.reader", reader_keys)
    if not isinstance(reader["id"], str) or not READER_ID_RE.match(reader["id"]):
        _breach("manifest.reader.id 非法：%r" % (reader["id"],))
    _need_str(reader["version"], "manifest.reader.version", maximum=80)
    _need_str(reader["implementation"], "manifest.reader.implementation", maximum=80)
    _need_const(reader["mode"], "manifest.reader.mode", "read-only")
    _need_sha(reader["artifact_sha256_before"], "manifest.reader.artifact_sha256_before")
    _need_sha(reader["artifact_sha256_after"], "manifest.reader.artifact_sha256_after")
    _need_const(reader["artifact_unchanged"], "manifest.reader.artifact_unchanged", True)
    for key in ("artifact_sha256_before", "artifact_sha256_after"):
        if reader[key] != artifact["sha256"]:
            _breach(
                "manifest.reader.%s 必须等于 artifact.sha256（读取器只读门）：%s != %s"
                % (key, reader[key], artifact["sha256"])
            )

    facts = _need_object(manifest["format_facts"], "manifest.format_facts")
    if not facts:
        _breach("manifest.format_facts 不得为空")

    coverage = _need_object(manifest["coverage"], "manifest.coverage")
    coverage_keys = (
        "status",
        "entries_total",
        "entries_read",
        "uncompressed_bytes_read",
        "unread_regions",
        "unsupported",
        "limits",
    )
    _need_keys(coverage, "manifest.coverage", coverage_keys)
    _no_extra_keys(coverage, "manifest.coverage", coverage_keys)
    _need_enum(coverage["status"], "manifest.coverage.status", MANIFEST_STATUSES)
    total = _need_int(coverage["entries_total"], "manifest.coverage.entries_total")
    read = _need_int(coverage["entries_read"], "manifest.coverage.entries_read")
    _need_int(coverage["uncompressed_bytes_read"], "manifest.coverage.uncompressed_bytes_read")
    if read > total:
        _breach("manifest.coverage.entries_read 不得大于 entries_total（%d > %d）" % (read, total))
    unread = _need_list(coverage["unread_regions"], "manifest.coverage.unread_regions")
    unsupported = _need_list(coverage["unsupported"], "manifest.coverage.unsupported")
    for label, regions in (("unread_regions", unread), ("unsupported", unsupported)):
        for index, region in enumerate(regions):
            where = "manifest.coverage.%s[%d]" % (label, index)
            _need_object(region, where)
            _need_keys(region, where, ("kind",))
            if not isinstance(region["kind"], str) or not re.match(r"^[a-z][a-z0-9_]*$", region["kind"]):
                _breach("%s.kind 非法：%r" % (where, region["kind"]))
            if "path" in region:
                _need_str(region["path"], where + ".path", maximum=1024)
    limits = _need_object(coverage["limits"], "manifest.coverage.limits")
    limit_keys = ("max_entries", "max_entry_bytes", "max_total_bytes")
    _need_keys(limits, "manifest.coverage.limits", limit_keys)
    _no_extra_keys(limits, "manifest.coverage.limits", limit_keys)
    for key in limit_keys:
        _need_int(limits[key], "manifest.coverage.limits.%s" % key, minimum=1)

    if coverage["status"] == "complete":
        if read != total:
            _breach("manifest.coverage.status=complete 但 entries_read != entries_total（%d != %d）" % (read, total))
        if unread or unsupported:
            _breach("manifest.coverage.status=complete 但仍有 unread_regions/unsupported")
    elif not (unread or unsupported or read < total):
        _breach("manifest.coverage.status=incomplete 却没有任何未读/不支持区域或条目缺口")
    if artifact["format"] == "wheel" and coverage["status"] == "complete":
        if facts.get("wheel.record_verified") is not True:
            _breach("wheel + coverage=complete 必须 wheel.record_verified=true")
        if facts.get("wheel.record_mismatches"):
            _breach("wheel + coverage=complete 必须 wheel.record_mismatches=[]")

    entries = _need_list(manifest["entries"], "manifest.entries", minimum=1)
    if len(entries) != read:
        _breach("manifest.entries 条数必须等于 coverage.entries_read（%d != %d）" % (len(entries), read))
    previous = None
    seen_paths = set()
    seen_ids = set()
    for index, entry in enumerate(entries):
        where = "manifest.entries[%d]" % index
        entry_keys = ("id", "path", "kind", "size_bytes", "sha256", "facts")
        _need_keys(entry, where, entry_keys)
        _no_extra_keys(entry, where, entry_keys)
        path = entry["path"]
        if not is_valid_entry_path(path):
            _breach("%s.path 非法（须为归档内相对路径、正斜杠、无冒号/反斜杠）：%r" % (where, path))
        if path in seen_paths:
            _breach("%s.path 重复：%s" % (where, path))
        seen_paths.add(path)
        encoded = path.encode("utf-8")
        if previous is not None and not previous < encoded:
            _breach("manifest.entries 必须按 path 的 UTF-8 字节序严格递增：%s" % where)
        previous = encoded
        _need_enum(entry["kind"], where + ".kind", ENTRY_KINDS)
        _need_int(entry["size_bytes"], where + ".size_bytes")
        _need_sha(entry["sha256"], where + ".sha256")
        entry_facts = _need_object(entry["facts"], where + ".facts")
        if not entry_facts:
            _breach("%s.facts 不得为空" % where)
        for key, value in entry_facts.items():
            if not isinstance(key, str) or not key:
                _breach("%s.facts 的键必须是非空字符串" % where)
            if not isinstance(value, (str, int, bool)) and value is not None:
                _breach("%s.facts[%s] 只允许字符串/整数/布尔/null" % (where, key))
        if not isinstance(entry["id"], str) or not ENTRY_ID_RE.match(entry["id"]):
            _breach("%s.id 非法：%r" % (where, entry["id"]))
        expected_id = "%s:%s!/%s" % (artifact["format"], artifact["sha256"], path)
        if entry["id"] != expected_id:
            _breach("%s.id 必须等于 %s（实际 %s）" % (where, expected_id, entry["id"]))
        if entry["id"] in seen_ids:
            _breach("%s.id 重复：%s" % (where, entry["id"]))
        seen_ids.add(entry["id"])
    return manifest


# ── acceptance-profile ─────────────────────────────────────────────────────
def validate_profile(profile) -> dict:
    _need_keys(profile, "profile", PROFILE_REQUIRED)
    _no_extra_keys(profile, "profile", PROFILE_REQUIRED)
    _need_const(profile["schema"], "profile.schema", PROFILE_SCHEMA)
    _need_delivery_id(profile["delivery_id"], "profile.delivery_id")

    policy = _need_object(profile["policy"], "profile.policy")
    _need_keys(policy, "profile.policy", ("id", "version"))
    _no_extra_keys(policy, "profile.policy", ("id", "version"))
    _need_const(policy["id"], "profile.policy.id", "byteproof.acceptance")
    _need_enum(policy["version"], "profile.policy.version", ("1",))

    scope = _need_object(profile["scope"], "profile.scope")
    scope_keys = ("artifact_format", "required_entries", "required_auditors", "optional_auditors")
    _need_keys(scope, "profile.scope", ("artifact_format", "required_entries", "required_auditors"))
    _no_extra_keys(scope, "profile.scope", scope_keys)
    _need_enum(scope["artifact_format"], "profile.scope.artifact_format", FORMATS)

    required_entries = _need_list(scope["required_entries"], "profile.scope.required_entries", minimum=1)
    seen_paths = set()
    for index, item in enumerate(required_entries):
        where = "profile.scope.required_entries[%d]" % index
        _need_keys(item, where, ("path", "sha256", "reason"))
        _no_extra_keys(item, where, ("path", "sha256", "reason"))
        if not is_valid_entry_path(item["path"]):
            _breach("%s.path 非法：%r" % (where, item["path"]))
        if item["path"] in seen_paths:
            _breach("%s.path 重复：%s" % (where, item["path"]))
        seen_paths.add(item["path"])
        _need_sha(item["sha256"], where + ".sha256")
        _need_str(item["reason"], where + ".reason", minimum=1, maximum=200)

    required_auditors = _need_list(
        scope["required_auditors"], "profile.scope.required_auditors", minimum=1
    )
    seen_organs = set()
    for index, item in enumerate(required_auditors):
        where = "profile.scope.required_auditors[%d]" % index
        keys = ("organ", "version", "required", "input_adapter", "required_checks")
        _need_keys(item, where, keys)
        _no_extra_keys(item, where, keys)
        if not isinstance(item["organ"], str) or not ORGAN_RE.match(item["organ"]):
            _breach("%s.organ 非法：%r" % (where, item["organ"]))
        if item["organ"] in seen_organs:
            _breach("%s.organ 重复：%s" % (where, item["organ"]))
        seen_organs.add(item["organ"])
        _need_str(item["version"], where + ".version", maximum=32)
        _need_const(item["required"], where + ".required", True)
        _need_str(item["input_adapter"], where + ".input_adapter", maximum=80)
        checks = _need_list(item["required_checks"], where + ".required_checks", minimum=1)
        if len(set(checks)) != len(checks):
            _breach("%s.required_checks 不得重复" % where)
        for check in checks:
            if not isinstance(check, str) or not RULE_RE.match(check):
                _breach("%s.required_checks 项非法：%r" % (where, check))

    if "optional_auditors" in scope:
        optional = _need_list(scope["optional_auditors"], "profile.scope.optional_auditors")
        for index, item in enumerate(optional):
            where = "profile.scope.optional_auditors[%d]" % index
            _need_keys(item, where, ("organ", "version", "required"))
            _no_extra_keys(item, where, ("organ", "version", "required"))
            if not isinstance(item["organ"], str) or not ORGAN_RE.match(item["organ"]):
                _breach("%s.organ 非法：%r" % (where, item["organ"]))
            _need_str(item["version"], where + ".version", maximum=32)
            _need_const(item["required"], where + ".required", False)

    allowances = _need_object(profile["allowances"], "profile.allowances")
    allowance_keys = (
        "metadata_facts",
        "budget",
        "content_hash_change",
        "unknown_entries",
        "unknown_facts",
    )
    _need_keys(allowances, "profile.allowances", allowance_keys)
    _no_extra_keys(allowances, "profile.allowances", allowance_keys)
    metadata = _need_list(allowances["metadata_facts"], "profile.allowances.metadata_facts")
    classes = set()
    for index, item in enumerate(metadata):
        where = "profile.allowances.metadata_facts[%d]" % index
        _need_keys(item, where, ("fact", "class"))
        _no_extra_keys(item, where, ("fact", "class"))
        _need_enum(item["fact"], where + ".fact", METADATA_FACT_KEYS)
        _need_enum(item["class"], where + ".class", METADATA_CLASSES)
        classes.add(item["class"])
    budget = _need_list(allowances["budget"], "profile.allowances.budget")
    if len(set(budget)) != len(budget):
        _breach("profile.allowances.budget 不得重复")
    for item in budget:
        _need_enum(item, "profile.allowances.budget 项", METADATA_CLASSES)
    missing = sorted(classes - set(budget))
    if missing:
        _breach("profile.allowances.budget 必须覆盖每个 metadata_facts.class，缺：%s" % ", ".join(missing))
    _need_const(allowances["content_hash_change"], "profile.allowances.content_hash_change", "never")
    _need_const(allowances["unknown_entries"], "profile.allowances.unknown_entries", "block")
    _need_const(allowances["unknown_facts"], "profile.allowances.unknown_facts", "block")

    coverage_policy = _need_object(profile["coverage_policy"], "profile.coverage_policy")
    policy_keys = ("required_manifest_coverage", "missing_reader", "missing_required_entry")
    _need_keys(coverage_policy, "profile.coverage_policy", policy_keys)
    _no_extra_keys(coverage_policy, "profile.coverage_policy", policy_keys)
    _need_const(
        coverage_policy["required_manifest_coverage"],
        "profile.coverage_policy.required_manifest_coverage",
        "complete",
    )
    _need_const(coverage_policy["missing_reader"], "profile.coverage_policy.missing_reader", "incomplete")
    _need_const(
        coverage_policy["missing_required_entry"],
        "profile.coverage_policy.missing_required_entry",
        "rejected",
    )

    budget_block = _need_object(profile["budget"], "profile.budget")
    budget_keys = ("max_entries", "max_entry_bytes", "max_total_bytes")
    _need_keys(budget_block, "profile.budget", budget_keys)
    _no_extra_keys(budget_block, "profile.budget", budget_keys)
    for key in budget_keys:
        _need_int(budget_block[key], "profile.budget.%s" % key, minimum=1)
    return profile


# ── acceptance-receipt ─────────────────────────────────────────────────────
def canonical_json(payload) -> str:
    return json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def sha256_of_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def receipt_digest(receipt: Mapping) -> str:
    """``identity + coverage + findings + result`` 的规范 JSON 之 sha256（不含 party/comparison）。"""
    payload = {key: receipt[key] for key in ("identity", "coverage", "findings", "result")}
    return sha256_of_text(canonical_json(payload))


def seal_receipt(receipt: dict) -> dict:
    """先算摘要再校验：摘要不自洽的回执不得发布。"""
    receipt["receipt_digest"] = receipt_digest(receipt)
    validate_receipt(receipt)
    return receipt


def validate_receipt(receipt, check_digest: bool = True) -> dict:
    """回执形状 + 状态闭包 + 摘要自洽。

    ``check_digest=False`` 只给 ``receipt verify`` 用：被核回执是**对照对象**，
    它自己的 ``receipt_digest`` 与内容不自洽时必须能被定位成第一处分歧，
    而不是让重验直接停在"输入违约"。``pack accept`` 恒用默认值。
    """
    _need_keys(receipt, "receipt", RECEIPT_REQUIRED)
    _no_extra_keys(receipt, "receipt", RECEIPT_REQUIRED)
    _need_const(receipt["schema"], "receipt.schema", RECEIPT_SCHEMA)
    _need_delivery_id(receipt["delivery_id"], "receipt.delivery_id")
    _need_enum(receipt["status"], "receipt.status", STATUSES)

    identity = _need_object(receipt["identity"], "receipt.identity")
    _need_keys(identity, "receipt.identity", ("artifact", "profile", "manifest"))
    _no_extra_keys(identity, "receipt.identity", ("artifact", "profile", "manifest"))
    artifact = _need_object(identity["artifact"], "receipt.identity.artifact")
    _need_keys(artifact, "receipt.identity.artifact", ("filename", "format", "size_bytes", "sha256"))
    _no_extra_keys(artifact, "receipt.identity.artifact", ("filename", "format", "size_bytes", "sha256"))
    _need_str(artifact["filename"], "receipt.identity.artifact.filename", maximum=255)
    _need_enum(artifact["format"], "receipt.identity.artifact.format", FORMATS)
    _need_int(artifact["size_bytes"], "receipt.identity.artifact.size_bytes", minimum=1)
    _need_sha(artifact["sha256"], "receipt.identity.artifact.sha256")
    for key in ("profile", "manifest"):
        ref = _need_object(identity[key], "receipt.identity.%s" % key)
        keys = ("delivery_id", "sha256", "status") if key == "manifest" else ("delivery_id", "sha256")
        _need_keys(ref, "receipt.identity.%s" % key, keys)
        _no_extra_keys(ref, "receipt.identity.%s" % key, keys)
        _need_delivery_id(ref["delivery_id"], "receipt.identity.%s.delivery_id" % key)
        _need_sha(ref["sha256"], "receipt.identity.%s.sha256" % key)
        if key == "manifest":
            _need_enum(ref["status"], "receipt.identity.manifest.status", MANIFEST_STATUSES)
    if identity["profile"]["delivery_id"] != receipt["delivery_id"]:
        _breach("receipt.identity.profile.delivery_id 必须等于 receipt.delivery_id")
    if identity["manifest"]["delivery_id"] != receipt["delivery_id"]:
        _breach("receipt.identity.manifest.delivery_id 必须等于 receipt.delivery_id")

    parties = _need_object(receipt["parties"], "receipt.parties")
    _need_keys(parties, "receipt.parties", ("sender", "receiver"))
    _no_extra_keys(parties, "receipt.parties", ("sender", "receiver"))
    for side in SIDES:
        block = _need_object(parties[side], "receipt.parties.%s" % side)
        _need_keys(block, "receipt.parties.%s" % side, ("party_id", "tool"))
        _no_extra_keys(block, "receipt.parties.%s" % side, ("party_id", "tool"))
        _need_str(block["party_id"], "receipt.parties.%s.party_id" % side, maximum=80)
        _need_str(block["tool"], "receipt.parties.%s.tool" % side, maximum=80)

    party = _need_object(receipt["party"], "receipt.party")
    _need_keys(party, "receipt.party", ("side", "party_id", "tool"))
    _no_extra_keys(party, "receipt.party", ("side", "party_id", "tool"))
    _need_enum(party["side"], "receipt.party.side", SIDES)
    _need_str(party["party_id"], "receipt.party.party_id", maximum=80)
    _need_str(party["tool"], "receipt.party.tool", maximum=80)
    if party["party_id"] != parties[party["side"]]["party_id"]:
        _breach("receipt.party.party_id 必须与本侧 parties.%s.party_id 一致" % party["side"])

    coverage = _need_object(receipt["coverage"], "receipt.coverage")
    coverage_keys = ("manifest_status", "required_entries", "auditors", "summary")
    _need_keys(coverage, "receipt.coverage", coverage_keys)
    _no_extra_keys(coverage, "receipt.coverage", coverage_keys)
    _need_enum(coverage["manifest_status"], "receipt.coverage.manifest_status", MANIFEST_STATUSES)
    if coverage["manifest_status"] != identity["manifest"]["status"]:
        _breach("receipt.coverage.manifest_status 必须等于 identity.manifest.status")

    entries = _need_list(coverage["required_entries"], "receipt.coverage.required_entries")
    for index, item in enumerate(entries):
        where = "receipt.coverage.required_entries[%d]" % index
        keys = ("path", "expected_sha256", "observed_sha256", "status")
        _need_keys(item, where, keys)
        _no_extra_keys(item, where, keys)
        if not is_valid_entry_path(item["path"]):
            _breach("%s.path 非法：%r" % (where, item["path"]))
        _need_sha(item["expected_sha256"], where + ".expected_sha256")
        if item["observed_sha256"] is not None:
            _need_sha(item["observed_sha256"], where + ".observed_sha256")
        _need_enum(item["status"], where + ".status", ENTRY_STATUSES)
        if item["status"] == "checked" and item["observed_sha256"] != item["expected_sha256"]:
            _breach("%s.status=checked 但 observed != expected" % where)
        if item["status"] == "missing" and item["observed_sha256"] is not None:
            _breach("%s.status=missing 但 observed_sha256 非 null" % where)
        if item["status"] == "hash_mismatch" and (
            item["observed_sha256"] is None or item["observed_sha256"] == item["expected_sha256"]
        ):
            _breach("%s.status=hash_mismatch 但 observed 为空或等于 expected" % where)
        if item["status"] == "not_checked" and item["observed_sha256"] is not None:
            _breach("%s.status=not_checked 但 observed_sha256 非 null" % where)

    auditors = _need_list(coverage["auditors"], "receipt.coverage.auditors")
    for index, item in enumerate(auditors):
        where = "receipt.coverage.auditors[%d]" % index
        keys = ("organ", "version", "required", "status", "records", "notes")
        _need_keys(item, where, keys)
        _no_extra_keys(item, where, keys)
        if not isinstance(item["organ"], str) or not ORGAN_RE.match(item["organ"]):
            _breach("%s.organ 非法：%r" % (where, item["organ"]))
        _need_str(item["version"], where + ".version", maximum=32)
        if not isinstance(item["required"], bool):
            _breach("%s.required 必须是布尔" % where)
        _need_enum(item["status"], where + ".status", AUDITOR_STATUSES)
        _need_int(item["records"], where + ".records")
        notes = _need_list(item["notes"], where + ".notes")
        for note in notes:
            _need_str(note, where + ".notes 项", minimum=1, maximum=400)
        if item["status"] == "not_required" and item["required"]:
            _breach("%s.status=not_required 但 required=true" % where)

    summary = _need_object(coverage["summary"], "receipt.coverage.summary")
    summary_keys = (
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    )
    _need_keys(summary, "receipt.coverage.summary", summary_keys)
    _no_extra_keys(summary, "receipt.coverage.summary", summary_keys)
    for key in summary_keys[:-1]:
        _need_int(summary[key], "receipt.coverage.summary.%s" % key)
    _need_enum(summary["status"], "receipt.coverage.summary.status", MANIFEST_STATUSES)
    if summary["required_entry_checked"] > summary["required_entry_total"]:
        _breach("receipt.coverage.summary.required_entry_checked 不得大于总数")
    if summary["required_auditor_checked"] > summary["required_auditor_total"]:
        _breach("receipt.coverage.summary.required_auditor_checked 不得大于总数")
    if summary["required_entry_total"] != len(entries):
        _breach("receipt.coverage.summary.required_entry_total 必须等于 required_entries 条数")
    required_auditors = [item for item in auditors if item["required"]]
    if summary["required_auditor_total"] != len(required_auditors):
        _breach("receipt.coverage.summary.required_auditor_total 必须等于 required=true 的 auditors 条数")
    checked_entries = sum(1 for item in entries if item["status"] == "checked")
    if summary["required_entry_checked"] != checked_entries:
        _breach("receipt.coverage.summary.required_entry_checked 与逐项 status 不一致")
    checked_auditors = sum(1 for item in required_auditors if item["status"] == "checked")
    if summary["required_auditor_checked"] != checked_auditors:
        _breach("receipt.coverage.summary.required_auditor_checked 与逐项 status 不一致")
    coverage_complete = (
        summary["status"] == "complete"
        and checked_entries == len(entries)
        and checked_auditors == len(required_auditors)
    )
    if coverage_complete and coverage["manifest_status"] != "complete":
        _breach("receipt.coverage.summary.status=complete 但 manifest_status != complete")

    findings = _need_list(receipt["findings"], "receipt.findings")
    seen_findings = set()
    counts = {severity: 0 for severity in SEVERITIES}
    blocking = 0
    for index, finding in enumerate(findings):
        where = "receipt.findings[%d]" % index
        keys = ("finding_id", "organ", "rule_id", "severity", "blocking", "location", "evidence")
        _need_keys(finding, where, keys)
        _no_extra_keys(finding, where, keys)
        if not isinstance(finding["finding_id"], str) or not FINDING_ID_RE.match(finding["finding_id"]):
            _breach("%s.finding_id 非法：%r" % (where, finding["finding_id"]))
        if finding["finding_id"] in seen_findings:
            _breach("%s.finding_id 重复：%s" % (where, finding["finding_id"]))
        seen_findings.add(finding["finding_id"])
        if not isinstance(finding["organ"], str) or not ORGAN_RE.match(finding["organ"]):
            _breach("%s.organ 非法：%r" % (where, finding["organ"]))
        if not isinstance(finding["rule_id"], str) or not RULE_RE.match(finding["rule_id"]):
            _breach("%s.rule_id 非法：%r" % (where, finding["rule_id"]))
        _need_enum(finding["severity"], where + ".severity", SEVERITIES)
        if not isinstance(finding["blocking"], bool):
            _breach("%s.blocking 必须是布尔" % where)
        if finding["severity"] == "error" and not finding["blocking"]:
            _breach("%s.severity=error 必须 blocking=true" % where)
        if finding["severity"] != "error" and finding["blocking"]:
            _breach("%s 只有 error 可以 blocking=true" % where)
        location = _need_object(finding["location"], where + ".location")
        if not location:
            _breach("%s.location 至少给出 path/entry_id/field/offset 之一" % where)
        _no_extra_keys(location, where + ".location", ("path", "entry_id", "field", "offset"))
        for key in ("path", "entry_id", "field"):
            if key in location:
                _need_str(location[key], "%s.location.%s" % (where, key), maximum=2048)
        if "offset" in location:
            _need_int(location["offset"], where + ".location.offset")
        _need_object(finding["evidence"], where + ".evidence")
        counts[finding["severity"]] += 1
        if finding["blocking"]:
            blocking += 1

    result = _need_object(receipt["result"], "receipt.result")
    result_keys = (
        "error_count",
        "warn_count",
        "info_count",
        "blocking_count",
        "blocking_reasons",
        "incomplete_reasons",
        "summary",
    )
    _need_keys(result, "receipt.result", result_keys)
    _no_extra_keys(result, "receipt.result", result_keys)
    for key in ("error_count", "warn_count", "info_count", "blocking_count"):
        _need_int(result[key], "receipt.result.%s" % key)
    if result["error_count"] != counts["error"]:
        _breach("receipt.result.error_count 必须等于 findings 里 error 条数")
    if result["warn_count"] != counts["warn"]:
        _breach("receipt.result.warn_count 必须等于 findings 里 warn 条数")
    if result["info_count"] != counts["info"]:
        _breach("receipt.result.info_count 必须等于 findings 里 info 条数")
    if result["blocking_count"] != blocking:
        _breach("receipt.result.blocking_count 必须等于 findings 里 blocking=true 条数")
    blocking_reasons = _need_list(result["blocking_reasons"], "receipt.result.blocking_reasons")
    if len(set(blocking_reasons)) != len(blocking_reasons):
        _breach("receipt.result.blocking_reasons 不得重复")
    for reason in blocking_reasons:
        _need_enum(reason, "receipt.result.blocking_reasons 项", BLOCKING_REASONS)
    incomplete_reasons = _need_list(result["incomplete_reasons"], "receipt.result.incomplete_reasons")
    if len(set(incomplete_reasons)) != len(incomplete_reasons):
        _breach("receipt.result.incomplete_reasons 不得重复")
    for reason in incomplete_reasons:
        _need_enum(reason, "receipt.result.incomplete_reasons 项", INCOMPLETE_REASONS)
    _need_str(result["summary"], "receipt.result.summary", minimum=1, maximum=400)

    if receipt["status"] == "accepted":
        if incomplete_reasons:
            _breach("receipt.status=accepted 不得带 incomplete_reasons（accepted 与 incomplete 不可并存）")
        if result["error_count"] or result["blocking_count"]:
            _breach("receipt.status=accepted 不得带 error/blocking（accepted 与 error 不可并存）")
        if blocking_reasons:
            _breach("receipt.status=accepted 不得带 blocking_reasons")
        if not coverage_complete:
            _breach("receipt.status=accepted 要求覆盖矩阵 complete 且全部必需项 checked")
        if receipt["exit_code"] != 0:
            _breach("receipt.status=accepted 必须 exit_code=0")
    elif receipt["status"] == "rejected":
        if incomplete_reasons:
            _breach("receipt.status=rejected 不得带 incomplete_reasons（两态不可并存）")
        if result["error_count"] == 0 and not blocking_reasons:
            _breach("receipt.status=rejected 必须有 error 或 blocking_reasons")
        if receipt["exit_code"] != 1:
            _breach("receipt.status=rejected 必须 exit_code=1")
    else:
        if not incomplete_reasons:
            _breach("receipt.status=incomplete 必须有 incomplete_reasons")
        if receipt["exit_code"] != 1:
            _breach("receipt.status=incomplete 必须 exit_code=1")

    _need_sha(receipt["receipt_digest"], "receipt.receipt_digest")
    if check_digest and receipt["receipt_digest"] != receipt_digest(receipt):
        _breach("receipt.receipt_digest 与 identity+coverage+findings+result 的规范摘要不一致")

    comparison = _need_object(receipt["comparison"], "receipt.comparison")
    comparison_keys = ("counterpart", "agreement", "first_divergence")
    _need_keys(comparison, "receipt.comparison", comparison_keys)
    _no_extra_keys(comparison, "receipt.comparison", comparison_keys)
    counterpart = _need_object(comparison["counterpart"], "receipt.comparison.counterpart")
    _need_keys(counterpart, "receipt.comparison.counterpart", ("side", "receipt_digest", "status"))
    _no_extra_keys(counterpart, "receipt.comparison.counterpart", ("side", "receipt_digest", "status"))
    _need_enum(counterpart["side"], "receipt.comparison.counterpart.side", SIDES)
    _need_sha(counterpart["receipt_digest"], "receipt.comparison.counterpart.receipt_digest")
    _need_enum(counterpart["status"], "receipt.comparison.counterpart.status", STATUSES)
    _need_enum(comparison["agreement"], "receipt.comparison.agreement", AGREEMENTS)
    if comparison["agreement"] == "same":
        if counterpart["receipt_digest"] != receipt["receipt_digest"]:
            _breach("receipt.comparison.agreement=same 要求两侧 receipt_digest 相等")
        if comparison["first_divergence"] is not None:
            _breach("receipt.comparison.agreement=same 要求 first_divergence=null")
    elif comparison["agreement"] == "different":
        if comparison["first_divergence"] is None:
            _breach("receipt.comparison.agreement=different 必须给出 first_divergence")
    elif comparison["first_divergence"] is not None:
        _breach("receipt.comparison.agreement=not_compared 时 first_divergence 必须为 null")
    if comparison["first_divergence"] is not None:
        divergence = _need_object(comparison["first_divergence"], "receipt.comparison.first_divergence")
        div_keys = ("kind", "sequence", "left_value", "right_value")
        _need_keys(divergence, "receipt.comparison.first_divergence", div_keys)
        _no_extra_keys(
            divergence,
            "receipt.comparison.first_divergence",
            div_keys + ("path", "entry_id", "field", "byte_offset"),
        )
        _need_enum(divergence["kind"], "receipt.comparison.first_divergence.kind", DIVERGENCE_KINDS)
        _need_int(divergence["sequence"], "receipt.comparison.first_divergence.sequence")

    _need_int(receipt["exit_code"], "receipt.exit_code")
    if receipt["exit_code"] not in (0, 1, 2, 3):
        _breach("receipt.exit_code 只允许 0/1/2/3（实际 %r）" % (receipt["exit_code"],))
    return receipt


# ── receipt-verify ─────────────────────────────────────────────────────────
def _need_divergence(value, where: str):
    divergence = _need_object(value, where)
    keys = ("kind", "sequence", "left_value", "right_value")
    _need_keys(divergence, where, keys)
    _no_extra_keys(divergence, where, keys + ("path", "entry_id", "field", "byte_offset"))
    _need_enum(divergence["kind"], where + ".kind", DIVERGENCE_KINDS)
    _need_int(divergence["sequence"], where + ".sequence")
    for label in ("left_value", "right_value"):
        item = divergence[label]
        if item is not None and not isinstance(item, (str, int, bool)):
            _breach("%s.%s 只允许字符串/整数/布尔/null" % (where, label))
    for label, maximum in (("path", 1024), ("entry_id", 2048), ("field", 512)):
        if label in divergence:
            _need_str(divergence[label], "%s.%s" % (where, label), maximum=maximum)
    if "byte_offset" in divergence:
        _need_int(divergence["byte_offset"], where + ".byte_offset")
    return divergence


def validate_verify(verify) -> dict:
    """``receipt-verify`` 形状 + 对照闭包。

    除 schema 的 const/enum/required 外，这里拒绝四类"看起来通过"的写法：

    * ``recompute.trusted_receipt_numbers`` / ``trusted_receipt_results`` 为真
      （把被核回执的数字/结论当输入）；
    * ``integrity.scope`` 写成 ``correctness``（把哈希一致冒充内容正确）；
    * ``comparison.status`` 与 ``exit_code`` 不对应（``match`` 必须 0，``mismatch`` /
      ``incomplete`` 必须 1，``invalid_input`` 必须 2，``contract_breach`` 必须 3）；
    * ``match`` 却带第一处分歧或 ``mismatch_count`` 为 0，或 ``incomplete`` 而重算
      并不 incomplete。
    """
    _need_keys(verify, "verify", VERIFY_REQUIRED)
    _no_extra_keys(verify, "verify", VERIFY_REQUIRED)
    _need_const(verify["schema"], "verify.schema", VERIFY_SCHEMA)
    _need_delivery_id(verify["delivery_id"], "verify.delivery_id")

    verifier = _need_object(verify["verifier"], "verify.verifier")
    verifier_keys = ("party_id", "tool")
    _need_keys(verifier, "verify.verifier", verifier_keys)
    _no_extra_keys(verifier, "verify.verifier", verifier_keys)
    _need_str(verifier["party_id"], "verify.verifier.party_id", maximum=80)
    _need_str(verifier["tool"], "verify.verifier.tool", maximum=80)

    artifact = _need_object(verify["artifact"], "verify.artifact")
    artifact_keys = ("filename", "format", "size_bytes", "sha256")
    _need_keys(artifact, "verify.artifact", artifact_keys)
    _no_extra_keys(artifact, "verify.artifact", artifact_keys)
    _need_str(artifact["filename"], "verify.artifact.filename", maximum=255)
    if not FILE_NAME_RE.match(artifact["filename"]):
        _breach("verify.artifact.filename 不得含路径分隔符或盘符冒号")
    _need_enum(artifact["format"], "verify.artifact.format", FORMATS)
    _need_int(artifact["size_bytes"], "verify.artifact.size_bytes", minimum=1)
    _need_sha(artifact["sha256"], "verify.artifact.sha256")

    for label in ("profile_ref",):
        ref = _need_object(verify[label], "verify.%s" % label)
        ref_keys = ("delivery_id", "sha256")
        _need_keys(ref, "verify.%s" % label, ref_keys)
        _no_extra_keys(ref, "verify.%s" % label, ref_keys)
        _need_delivery_id(ref["delivery_id"], "verify.%s.delivery_id" % label)
        _need_sha(ref["sha256"], "verify.%s.sha256" % label)
        if ref["delivery_id"] != verify["delivery_id"]:
            _breach("verify.%s.delivery_id 必须等于 verify.delivery_id" % label)

    receipt_ref = _need_object(verify["receipt_ref"], "verify.receipt_ref")
    receipt_ref_keys = ("delivery_id", "sha256", "status", "receipt_digest", "artifact_sha256", "manifest_sha256")
    _need_keys(receipt_ref, "verify.receipt_ref", receipt_ref_keys)
    _no_extra_keys(receipt_ref, "verify.receipt_ref", receipt_ref_keys)
    _need_delivery_id(receipt_ref["delivery_id"], "verify.receipt_ref.delivery_id")
    if receipt_ref["delivery_id"] != verify["delivery_id"]:
        _breach("verify.receipt_ref.delivery_id 必须等于 verify.delivery_id")
    _need_enum(receipt_ref["status"], "verify.receipt_ref.status", STATUSES)
    for key in ("sha256", "receipt_digest", "artifact_sha256", "manifest_sha256"):
        _need_sha(receipt_ref[key], "verify.receipt_ref.%s" % key)

    reread = _need_object(verify["reread"], "verify.reread")
    reread_keys = (
        "artifact_sha256_before",
        "artifact_sha256_after",
        "artifact_unchanged",
        "entries_total",
        "entries_read",
        "claimed_manifest_sha256",
        "recomputed_manifest_sha256",
        "manifest_match",
    )
    _need_keys(reread, "verify.reread", reread_keys)
    _no_extra_keys(reread, "verify.reread", reread_keys)
    for key in ("artifact_sha256_before", "artifact_sha256_after"):
        _need_sha(reread[key], "verify.reread.%s" % key)
    _need_const(reread["artifact_unchanged"], "verify.reread.artifact_unchanged", True)
    total = _need_int(reread["entries_total"], "verify.reread.entries_total")
    read = _need_int(reread["entries_read"], "verify.reread.entries_read")
    if read > total:
        _breach("verify.reread.entries_read 不得大于 entries_total（%d > %d）" % (read, total))
    for key in ("claimed_manifest_sha256", "recomputed_manifest_sha256"):
        _need_sha(reread[key], "verify.reread.%s" % key)
    if not isinstance(reread["manifest_match"], bool):
        _breach("verify.reread.manifest_match 必须是布尔")
    if reread["manifest_match"] != (reread["claimed_manifest_sha256"] == reread["recomputed_manifest_sha256"]):
        _breach("verify.reread.manifest_match 必须等于两份 manifest 摘要是否相等")
    if reread["artifact_sha256_before"] != reread["artifact_sha256_after"]:
        _breach("verify.reread 读取前后工件 sha256 必须相等（只读门）")
    if reread["artifact_sha256_before"] != artifact["sha256"]:
        _breach("verify.reread 的工件 sha256 必须等于 verify.artifact.sha256")

    recompute = _need_object(verify["recompute"], "verify.recompute")
    recompute_keys = (
        "performed",
        "trusted_receipt_numbers",
        "trusted_receipt_results",
        "source",
        "status",
        "coverage_summary",
        "finding_counts",
        "first_divergence",
    )
    _need_keys(recompute, "verify.recompute", recompute_keys)
    _no_extra_keys(recompute, "verify.recompute", recompute_keys)
    _need_const(recompute["performed"], "verify.recompute.performed", True)
    _need_const(recompute["trusted_receipt_numbers"], "verify.recompute.trusted_receipt_numbers", False)
    _need_const(recompute["trusted_receipt_results"], "verify.recompute.trusted_receipt_results", False)
    _need_const(recompute["source"], "verify.recompute.source", RECOMPUTE_SOURCE)
    _need_enum(recompute["status"], "verify.recompute.status", STATUSES)

    summary = _need_object(recompute["coverage_summary"], "verify.recompute.coverage_summary")
    summary_keys = (
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    )
    _need_keys(summary, "verify.recompute.coverage_summary", summary_keys)
    _no_extra_keys(summary, "verify.recompute.coverage_summary", summary_keys)
    for key in summary_keys[:-1]:
        _need_int(summary[key], "verify.recompute.coverage_summary.%s" % key)
    _need_enum(summary["status"], "verify.recompute.coverage_summary.status", MANIFEST_STATUSES)
    if summary["required_entry_checked"] > summary["required_entry_total"]:
        _breach("verify.recompute.coverage_summary.required_entry_checked 不得大于总数")
    if summary["required_auditor_checked"] > summary["required_auditor_total"]:
        _breach("verify.recompute.coverage_summary.required_auditor_checked 不得大于总数")
    if summary["status"] == "complete" and (
        summary["required_entry_checked"] != summary["required_entry_total"]
        or summary["required_auditor_checked"] != summary["required_auditor_total"]
    ):
        _breach("verify.recompute.coverage_summary.status=complete 要求必需项全部 checked")

    counts = _need_object(recompute["finding_counts"], "verify.recompute.finding_counts")
    counts_keys = ("error", "warn", "info", "blocking")
    _need_keys(counts, "verify.recompute.finding_counts", counts_keys)
    _no_extra_keys(counts, "verify.recompute.finding_counts", counts_keys)
    for key in counts_keys:
        _need_int(counts[key], "verify.recompute.finding_counts.%s" % key)
    if counts["blocking"] > counts["error"]:
        _breach("verify.recompute.finding_counts.blocking 不得大于 error（只有 error 可阻断）")
    if recompute["status"] == "accepted" and (counts["error"] or counts["blocking"]):
        _breach("verify.recompute.status=accepted 不得带 error/blocking 缺陷")
    if recompute["status"] == "accepted" and summary["status"] != "complete":
        _breach("verify.recompute.status=accepted 要求重算覆盖 complete")

    recompute_first = recompute["first_divergence"]
    if recompute_first is not None:
        _need_divergence(recompute_first, "verify.recompute.first_divergence")

    integrity = _need_object(verify["integrity"], "verify.integrity")
    integrity_keys = ("scope", "artifact_sha256_recheck", "profile_sha256_recheck", "manifest_sha256_recheck")
    _need_keys(integrity, "verify.integrity", integrity_keys)
    _no_extra_keys(integrity, "verify.integrity", integrity_keys)
    _need_const(integrity["scope"], "verify.integrity.scope", INTEGRITY_SCOPE)
    for key in integrity_keys[1:]:
        if not isinstance(integrity[key], bool):
            _breach("verify.integrity.%s 必须是布尔" % key)
    if integrity["artifact_sha256_recheck"] != (
        verify["artifact"]["sha256"] == receipt_ref["artifact_sha256"]
    ):
        _breach("verify.integrity.artifact_sha256_recheck 必须等于重读 sha256 与回执声明是否相等")
    if integrity["manifest_sha256_recheck"] != (
        reread["claimed_manifest_sha256"] == receipt_ref["manifest_sha256"]
    ):
        _breach("verify.integrity.manifest_sha256_recheck 必须等于 manifest 文件摘要与回执声明是否相等")

    comparison = _need_object(verify["comparison"], "verify.comparison")
    comparison_keys = ("status", "first_divergence", "mismatch_count")
    _need_keys(comparison, "verify.comparison", comparison_keys)
    _no_extra_keys(comparison, "verify.comparison", comparison_keys)
    _need_enum(comparison["status"], "verify.comparison.status", COMPARISONS)
    mismatches = _need_int(comparison["mismatch_count"], "verify.comparison.mismatch_count")
    comparison_first = comparison["first_divergence"]
    if comparison_first is not None:
        _need_divergence(comparison_first, "verify.comparison.first_divergence")
    if comparison_first != recompute_first:
        _breach("verify.comparison.first_divergence 必须与 recompute.first_divergence 一致")
    if mismatches and comparison_first is None:
        _breach("verify.comparison.mismatch_count > 0 时必须给出 first_divergence")

    state = comparison["status"]
    if state == "match":
        if comparison_first is not None or mismatches:
            _breach("verify.comparison.status=match 要求 first_divergence=null 且 mismatch_count=0")
        if recompute["status"] != receipt_ref["status"]:
            _breach("verify.comparison.status=match 要求重算状态与被核回执一致")
        if not all(integrity[key] for key in integrity_keys[1:]):
            _breach("verify.comparison.status=match 要求三项输入摘要重核全部为真")
    elif state == "mismatch":
        if comparison_first is None or not mismatches:
            _breach("verify.comparison.status=mismatch 必须给出 first_divergence 且 mismatch_count≥1")
    elif state == "incomplete":
        if recompute["status"] != "incomplete":
            _breach("verify.comparison.status=incomplete 要求重算也是 incomplete")

    _need_int(verify["exit_code"], "verify.exit_code")
    if verify["exit_code"] != COMPARISON_EXIT[state]:
        _breach(
            "verify.exit_code 必须与 comparison.status 对应：%s -> %d（实际 %r）"
            % (state, COMPARISON_EXIT[state], verify["exit_code"])
        )
    return verify