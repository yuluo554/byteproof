#!/usr/bin/env python3
"""R2.2a 双环境验收 harness：同一份真实 wheel 在两个独立 CI runner 各自出回执，再在第三环境对照。

四个模式（都是**装配**，不是第二套判定逻辑）：

    profile --manifest <json> --wheel <whl> --out <dir>
        由真实 wheel 的 manifest 生成 acceptance-profile（`byteproof.r2.profile/1`）。
    accept  --bundle <dir> --out <dir> --party sender|receiver [--os-label <label>]
        调产品 `pack accept` 出回执，再调 `receipt verify` 重验该回执；写本侧 summary。
    compare --receipt-a <dir> --receipt-b <dir> --bundle <dir> --out <dir>
        逐槽对照两侧（同 party）回执语义 + 两侧 verify 结论；实质差异 exit 1。
    caveat  --bundle <dir> --out <dir>
        构造一份**准确复现的 rejected 回执**并重验，锁定
        “verify `match` + rc0 ≠ 工件 accepted”。

边界（写在这里，免得被当成独立验证器）：

1. **它是 harness，不是独立验证器**：回执由产品 `pack accept` 生成，重验由产品
   `receipt verify` 生成；本脚本只做装配、取数、逐槽对照与断言。任何“判定”都以产品
   自己的输出为准，脚本不自立口径。
2. **只读输入**：wheel / manifest / profile 一律只读（含 caveat 模式：被改坏的是
   profile 的**副本**，落在 `--out` 里，不进 bundle）。
3. **只写 `--out`**：不写仓库、不写 bundle、不写系统临时目录。
4. **确定性**：不写时间戳/主机名/绝对路径；同一输入双跑字节一致（`sort_keys` + `\n`）。
5. **不冒充第二环境**：真正证明“两个干净环境”的是 workflow 里两个独立 runner 的
   job 结论与 run id；本脚本只对照两边产物。

bundle 目录形状（由 `.github/workflows/r2-double-env.yml` 的 build job 产出）：

    <bundle>/
      dist/<wheel>                              真实 wheel（只由 build job 构建一次）
      artifacts/<delivery>.manifest.json        pack inspect 产出
      artifacts/<delivery>.profile.json         本脚本 profile 模式产出

退出码：``0`` 通过 / ``1`` 断言或对照失败 / ``2`` 用法或输入不合法。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

#: 允许“未安装也能跑”：先按已安装包导入，失败再从仓内 ``src`` 兜底。
try:  # pragma: no cover - 两条分支各自在 CI / 本机走到
    from byteproof.cli import main as product_main
    from byteproof.pack import contract
except ModuleNotFoundError:  # pragma: no cover
    sys.path.insert(0, str(ROOT / "src"))
    from byteproof.cli import main as product_main
    from byteproof.pack import contract

DELIVERY_ID = "BP-R2-DOUBLE-001"
PROFILE_SCHEMA = "byteproof.r2.profile/1"
SEMANTICS_SCHEMA = "byteproof.r2.double-env.semantics/1"
SIDE_SCHEMA = "byteproof.r2.double-env.side/1"
CAVEAT_SCHEMA = "byteproof.r2.double-env.caveat/1"

#: 必需条目：取真实 wheel 里稳定、且分属两个来源的两项（代码入口 + 随包规则包）。
REQUIRED_ENTRIES = (
    ("byteproof/__init__.py", "包入口：身份锚点（代码源）"),
    ("byteproof/data/artifact-drift.basis.json", "随包规则包：验收依据（数据源）"),
)

#: 必需器官与门检：只钉已经真实接通的那一个适配器（其余核心仍属 R2.1d+）。
REQUIRED_AUDITOR = "artifact-drift"
REQUIRED_AUDITOR_VERSION = "1"
REQUIRED_AUDITOR_ADAPTER = "artifact-drift.container-facts/1"
REQUIRED_CHECKS = ("drift-t12",)

#: 容器元数据允许差：**零允许**。两侧读的是同一份字节，任何元数据差异都是真差异。
ALLOWED_METADATA_FACTS: tuple = ()
ALLOWED_BUDGET: tuple = ()

PARTIES = ("sender", "receiver")

EXIT_OK = 0
EXIT_FAIL = 1
EXIT_USAGE = 2


class UsageError(Exception):
    """输入/用法不合法（rc2）。"""


class AssertionFailed(Exception):
    """对照或断言不成立（rc1）。"""


# ── 通用小工具 ──────────────────────────────────────────────────────────────
def _canonical(payload) -> str:
    return json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def _sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _read_json(path: Path, label: str) -> dict:
    if not path.is_file():
        raise UsageError("%s 文件不存在：%s" % (label, path))
    try:
        with path.open("r", encoding="utf-8") as handle:
            payload = json.load(handle)
    except json.JSONDecodeError as exc:
        raise UsageError("%s 不是合法 JSON：%s（%s）" % (label, path, exc))
    if not isinstance(payload, dict):
        raise UsageError("%s 必须是 JSON 对象：%s" % (label, path))
    return payload


def _write_json(path: Path, payload) -> str:
    """稳定落盘：`sort_keys` + 紧凑缩进 + 恒 `\\n`（windows 也不写 CRLF）。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True) + "\n"
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)
    return _sha256_text(text)


def _posix(path: Path, base: Path) -> str:
    """相对 `base` 的 POSIX 路径：语义文件里不出现反斜杠与绝对路径。"""
    return path.relative_to(base).as_posix()


def _run_product(argv) -> int:
    """调产品 CLI（同一个进程）：回执与 verify 一律由产品自己生成。"""
    return product_main([str(item) for item in argv])


# ── bundle 发现与校验 ──────────────────────────────────────────────────────
def _single(paths, label: str) -> Path:
    items = sorted(paths, key=lambda item: item.name)
    if not items:
        raise UsageError("bundle 里找不到 %s" % label)
    if len(items) > 1:
        raise UsageError("bundle 里 %s 不唯一：%s" % (label, ", ".join(item.name for item in items)))
    return items[0]


def _discover_bundle(bundle_dir) -> dict:
    """定位并交叉校验 bundle 的三个输入；任何不一致都按 rc2 停（不猜）。"""
    bundle = Path(bundle_dir)
    if not bundle.is_dir():
        raise UsageError("bundle 目录不存在：%s" % bundle)
    wheel = _single(bundle.glob("dist/*.whl"), "真实 wheel（dist/*.whl）")
    manifest_path = _single(bundle.glob("artifacts/*.manifest.json"), "manifest")
    profile_path = _single(bundle.glob("artifacts/*.profile.json"), "profile")

    manifest = _read_json(manifest_path, "manifest")
    profile = _read_json(profile_path, "profile")
    contract.validate_manifest(manifest)
    contract.validate_profile(profile)

    wheel_sha = _file_sha256(wheel)
    if manifest["artifact"]["sha256"] != wheel_sha:
        raise UsageError(
            "manifest 描述的工件与 bundle 里的 wheel 不是同一份字节：%s != %s"
            % (manifest["artifact"]["sha256"], wheel_sha)
        )
    if manifest["artifact"]["filename"] != wheel.name:
        raise UsageError(
            "manifest.artifact.filename 与 bundle 里的 wheel 文件名不一致：%s != %s"
            % (manifest["artifact"]["filename"], wheel.name)
        )
    if manifest["delivery_id"] != profile["delivery_id"]:
        raise UsageError(
            "manifest 与 profile 的 delivery_id 不一致：%s != %s"
            % (manifest["delivery_id"], profile["delivery_id"])
        )
    return {
        "dir": bundle,
        "wheel": wheel,
        "manifest_path": manifest_path,
        "profile_path": profile_path,
        "manifest": manifest,
        "profile": profile,
        "wheel_sha256": wheel_sha,
    }


def _bundle_facts(bundle: dict) -> dict:
    """写进各份 JSON 的 bundle 身份：只有文件名/字节数/摘要，没有本机路径。"""
    wheel = bundle["wheel"]
    return {
        "delivery_id": bundle["profile"]["delivery_id"],
        "wheel": {
            "filename": wheel.name,
            "size_bytes": wheel.stat().st_size,
            "sha256": bundle["wheel_sha256"],
        },
        "manifest_sha256": _file_sha256(bundle["manifest_path"]),
        "profile_sha256": _file_sha256(bundle["profile_path"]),
    }


# ── profile ────────────────────────────────────────────────────────────────
def build_profile(manifest: dict) -> dict:
    """由 manifest 生成 profile：必需条目的 hash 取自**工件字节**，不取任何一侧声明。"""
    entries = {entry["path"]: entry for entry in manifest["entries"]}
    required = []
    for path, reason in REQUIRED_ENTRIES:
        if path not in entries:
            raise UsageError("manifest 里没有必需条目：%s" % path)
        required.append(
            {"path": path, "sha256": entries[path]["sha256"], "reason": reason}
        )
    profile = {
        "schema": PROFILE_SCHEMA,
        "delivery_id": DELIVERY_ID,
        "policy": {"id": "byteproof.acceptance", "version": "1"},
        "scope": {
            "artifact_format": manifest["artifact"]["format"],
            "required_entries": required,
            "required_auditors": [
                {
                    "organ": REQUIRED_AUDITOR,
                    "version": REQUIRED_AUDITOR_VERSION,
                    "required": True,
                    "input_adapter": REQUIRED_AUDITOR_ADAPTER,
                    "required_checks": list(REQUIRED_CHECKS),
                }
            ],
        },
        "allowances": {
            "metadata_facts": [
                {"fact": fact, "class": klass} for fact, klass in ALLOWED_METADATA_FACTS
            ],
            "budget": list(ALLOWED_BUDGET),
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
    # 用产品自己的校验器确认形状/闭包；不成立就是 harness 组装错了，直接停。
    contract.validate_profile(profile)
    return profile


def _profile_has_no_host_path(profile: dict) -> None:
    """profile 里不得出现本机绝对路径（windows 盘符或 POSIX 根）。"""
    for value in _walk_strings(profile):
        if value.startswith("/") or (len(value) > 2 and value[1] == ":" and value[2] in "\\/"):
            raise AssertionFailed("profile 里出现疑似本机绝对路径：%r" % (value,))


def _walk_strings(payload):
    if isinstance(payload, dict):
        for key in sorted(payload):
            yield from _walk_strings(payload[key])
    elif isinstance(payload, list):
        for item in payload:
            yield from _walk_strings(item)
    elif isinstance(payload, str):
        yield payload


def cmd_profile(args) -> int:
    manifest = _read_json(Path(args.manifest), "manifest")
    contract.validate_manifest(manifest)
    wheel = Path(args.wheel)
    if not wheel.is_file():
        raise UsageError("wheel 不存在：%s" % wheel)
    if manifest["artifact"]["sha256"] != _file_sha256(wheel):
        raise UsageError(
            "manifest 描述的工件与 --wheel 指向的字节不一致：%s != %s"
            % (manifest["artifact"]["sha256"], _file_sha256(wheel))
        )

    profile = build_profile(manifest)
    _profile_has_no_host_path(profile)
    out = Path(args.out)
    target = out / ("%s.profile.json" % profile["delivery_id"])
    digest = _write_json(target, profile)
    print("profile  :: %s" % profile["delivery_id"])
    print("schema   :: %s" % profile["schema"])
    for row in profile["scope"]["required_entries"]:
        print("required :: %s %s" % (row["sha256"][:12], row["path"]))
    print("auditor  :: %s v%s checks=%s" % (REQUIRED_AUDITOR, REQUIRED_AUDITOR_VERSION, ",".join(REQUIRED_CHECKS)))
    print("budget   :: %s" % (json.dumps(profile["allowances"]["budget"])))
    print("sha256   :: %s" % digest)
    print("out      :: %s" % target.name)
    return EXIT_OK


# ── accept（单侧：出一张回执 + 重验它）──────────────────────────────────────
def cmd_accept(args) -> int:
    bundle = _discover_bundle(args.bundle)
    delivery = bundle["profile"]["delivery_id"]
    out = Path(args.out)
    party = args.party
    os_label = args.os_label

    party_dir = out / party
    rc_accept = _run_product(
        [
            "pack", "accept",
            "--artifact", bundle["wheel"],
            "--manifest", bundle["manifest_path"],
            "--profile", bundle["profile_path"],
            "--out", party_dir,
            "--party", party,
        ]
    )
    receipt_path = party_dir / ("%s.receipt.json" % delivery)
    receipt = _read_json(receipt_path, "receipt")
    contract.validate_receipt(receipt)

    rc_verify = _run_product(
        [
            "receipt", "verify",
            "--artifact", bundle["wheel"],
            "--manifest", bundle["manifest_path"],
            "--profile", bundle["profile_path"],
            "--receipt", receipt_path,
            "--out", party_dir,
            "--party-id", party,
        ]
    )
    verify_path = party_dir / ("%s.verify.json" % delivery)
    verify = _read_json(verify_path, "verify")
    contract.validate_verify(verify)

    summary = {
        "schema": SIDE_SCHEMA,
        "delivery_id": delivery,
        "party": party,
        "os_label": os_label,
        "inputs": _bundle_facts(bundle),
        "receipt": {
            "file": _posix(receipt_path, out),
            "sha256": _file_sha256(receipt_path),
            "receipt_digest": receipt["receipt_digest"],
            "status": receipt["status"],
            "exit_code": rc_accept,
        },
        "verify": {
            "file": _posix(verify_path, out),
            "sha256": _file_sha256(verify_path),
            "comparison": verify["comparison"]["status"],
            "recompute_status": verify["recompute"]["status"],
            "mismatch_count": verify["comparison"]["mismatch_count"],
            "first_divergence": verify["comparison"]["first_divergence"],
            "exit_code": rc_verify,
        },
    }
    digest = _write_json(out / ("%s.summary.json" % party), summary)

    print("side     :: %s / %s" % (os_label, party))
    print("receipt  :: status=%s rc=%d digest=%s" % (receipt["status"], rc_accept, receipt["receipt_digest"]))
    print("verify   :: comparison=%s recompute=%s rc=%d" % (
        verify["comparison"]["status"], verify["recompute"]["status"], rc_verify))
    print("summary  :: sha256=%s" % digest)

    # 本批的正例路径要求：同一 profile 下真实 wheel 必须 accepted，且重验 match+rc0。
    # 不满足就是“这个 wheel 不过自己声明的 profile”——CI 必须红，不能降级成观察值。
    problems = []
    if receipt["status"] != "accepted":
        problems.append("回执不是 accepted，而是 %s" % receipt["status"])
    if rc_accept != EXIT_OK:
        problems.append("pack accept 退出码 %d（应 0）" % rc_accept)
    if verify["comparison"]["status"] != "match":
        problems.append("receipt verify comparison=%s（应 match）" % verify["comparison"]["status"])
    if rc_verify != EXIT_OK:
        problems.append("receipt verify 退出码 %d（应 0）" % rc_verify)
    if problems:
        raise AssertionFailed("；".join(problems))
    return EXIT_OK


# ── compare（两侧逐槽对照）─────────────────────────────────────────────────
def _sorted_rows(rows, key: str) -> dict:
    return {row[key]: row for row in rows}


def _entry_slots(left: dict, right: dict):
    left_rows = _sorted_rows(left["coverage"]["required_entries"], "path")
    right_rows = _sorted_rows(right["coverage"]["required_entries"], "path")
    for path in sorted(set(left_rows) | set(right_rows)):
        lrow = left_rows.get(path, {})
        rrow = right_rows.get(path, {})
        for field in ("expected_sha256", "observed_sha256", "status"):
            yield (
                "entry",
                "coverage.required_entries[%s].%s" % (path, field),
                lrow.get(field),
                rrow.get(field),
            )


def _auditor_slots(left: dict, right: dict):
    left_rows = _sorted_rows(left["coverage"]["auditors"], "organ")
    right_rows = _sorted_rows(right["coverage"]["auditors"], "organ")
    for organ in sorted(set(left_rows) | set(right_rows)):
        lrow = left_rows.get(organ, {})
        rrow = right_rows.get(organ, {})
        for field in ("status", "records", "version", "required"):
            yield (
                "auditor",
                "coverage.auditors[%s].%s" % (organ, field),
                lrow.get(field),
                rrow.get(field),
            )


def _semantic_slots(left: dict, right: dict):
    """顺序固定（对齐契约 §6 的 ①—⑤）：先整件身份，再条目、器官、findings、result。"""
    for field in ("sha256", "filename", "format", "size_bytes"):
        yield (
            "artifact",
            "identity.artifact.%s" % field,
            left["identity"]["artifact"].get(field),
            right["identity"]["artifact"].get(field),
        )
    yield from _entry_slots(left, right)
    yield from _auditor_slots(left, right)

    yield (
        "coverage",
        "coverage.manifest_status",
        left["coverage"].get("manifest_status"),
        right["coverage"].get("manifest_status"),
    )
    for field in (
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    ):
        yield (
            "coverage",
            "coverage.summary.%s" % field,
            left["coverage"]["summary"].get(field),
            right["coverage"]["summary"].get(field),
        )

    # findings 比两遍：先比“规则/等级/位置/证据”的投影，再比它的规范摘要。
    # 摘要那格能抓住投影看不见的字段（将来加键也不会漏），投影那格给出人可读的第一处分歧。
    yield ("findings", "findings", left["_findings"], right["_findings"])
    yield (
        "findings",
        "findings.sha256",
        left["_findings_sha256"],
        right["_findings_sha256"],
    )

    for field in ("error_count", "warn_count", "info_count", "blocking_count"):
        yield (
            "result",
            "result.%s" % field,
            left["result"].get(field),
            right["result"].get(field),
        )
    yield ("result", "receipt.status", left.get("status"), right.get("status"))
    for field in ("blocking_reasons", "incomplete_reasons"):
        yield (
            "result",
            "result.%s" % field,
            left["result"].get(field),
            right["result"].get(field),
        )

    yield ("digest", "receipt_digest", left["receipt_digest"], right["receipt_digest"])


def _finding_view(finding: dict) -> dict:
    location = finding.get("location") or {}
    return {
        "finding_id": finding.get("finding_id"),
        "organ": finding.get("organ"),
        "rule_id": finding.get("rule_id"),
        "severity": finding.get("severity"),
        "blocking": finding.get("blocking"),
        "location": {
            key: location.get(key) for key in ("path", "entry_id", "field", "offset")
        },
        "evidence": finding.get("evidence"),
    }


def _decorate(receipt: dict) -> dict:
    """给回执挂两个**比较用**的派生键（不改文件，只在内存里）。"""
    decorated = json.loads(json.dumps(receipt))
    views = [_finding_view(item) for item in decorated["findings"]]
    views.sort(key=lambda item: _canonical(item))
    decorated["_findings"] = views
    decorated["_findings_sha256"] = _sha256_text(_canonical(views))
    return decorated


def _side_view(root: Path, label: str) -> dict:
    """读一侧的 summary + 回执 + verify；summary 与实际文件必须互相对得上。"""
    summaries = {}
    for party in PARTIES:
        path = root / ("%s.summary.json" % party)
        if not path.is_file():
            raise UsageError("缺少 %s 侧 summary：%s" % (party, path))
        summaries[party] = _read_json(path, "%s summary" % party)
    os_labels = {summaries[party]["os_label"] for party in PARTIES}
    if len(os_labels) != 1:
        raise UsageError("%s 两侧 summary 的 os_label 不一致：%s" % (label, sorted(os_labels)))

    parties = {}
    for party in PARTIES:
        summary = summaries[party]
        if summary["party"] != party:
            raise UsageError("%s.summary.json party 字段不是 %s" % (party, party))
        receipt_path = root / summary["receipt"]["file"]
        verify_path = root / summary["verify"]["file"]
        receipt = _read_json(receipt_path, "%s receipt" % party)
        verify = _read_json(verify_path, "%s verify" % party)
        if _file_sha256(receipt_path) != summary["receipt"]["sha256"]:
            raise UsageError("%s 回执的字节摘要与 summary 声明不一致" % party)
        if _file_sha256(verify_path) != summary["verify"]["sha256"]:
            raise UsageError("%s verify 的字节摘要与 summary 声明不一致" % party)
        parties[party] = {
            "os_label": summary["os_label"],
            "receipt_path": receipt_path,
            "verify_path": verify_path,
            "receipt": _decorate(receipt),
            "verify": verify,
            "summary": summary,
        }
    return {
        "label": label,
        "root": root,
        "os_label": sorted(os_labels)[0],
        "parties": parties,
    }


def _party_facts(view: dict, party: str) -> dict:
    entry = view["parties"][party]
    receipt = entry["receipt"]
    verify = entry["verify"]
    return {
        "os_label": entry["os_label"],
        "receipt": {
            "file": _relative_label(view, entry["receipt_path"]),
            "sha256": _file_sha256(entry["receipt_path"]),
            "receipt_digest": receipt["receipt_digest"],
            "status": receipt["status"],
            "exit_code": receipt["exit_code"],
        },
        "coverage": {
            "manifest_status": receipt["coverage"].get("manifest_status"),
            "summary": receipt["coverage"]["summary"],
            "required_entries": receipt["coverage"]["required_entries"],
            "auditors": receipt["coverage"]["auditors"],
        },
        "findings": receipt["_findings"],
        "findings_sha256": receipt["_findings_sha256"],
        "result": receipt["result"],
        "verify": {
            "file": _relative_label(view, entry["verify_path"]),
            "sha256": _file_sha256(entry["verify_path"]),
            "comparison": verify["comparison"]["status"],
            "recompute_status": verify["recompute"]["status"],
            "mismatch_count": verify["comparison"]["mismatch_count"],
            "first_divergence": verify["comparison"]["first_divergence"],
            "exit_code": verify["exit_code"],
            "receipt_status": verify["receipt_ref"]["status"],
        },
    }


def _relative_label(view: dict, path: Path) -> str:
    """semantics.json 里的文件标签：相对该侧根目录、正斜杠（跨平台同形）。"""
    return _posix(path, view["root"])


def cmd_compare(args) -> int:
    bundle = _discover_bundle(args.bundle)
    facts = _bundle_facts(bundle)
    delivery = facts["delivery_id"]
    out = Path(args.out)

    side_a = _side_view(Path(args.receipt_a), "a")
    side_b = _side_view(Path(args.receipt_b), "b")

    checks = []

    def check(identifier: str, ok: bool, detail: str) -> None:
        checks.append({"id": identifier, "ok": bool(ok), "detail": detail})

    # ① 两侧读的是同一份字节（同一 wheel / manifest / profile 的摘要）
    check(
        "distinct_env_labels",
        side_a["os_label"] != side_b["os_label"],
        "两侧 os_label 必须不同（否则是同机双目录，不是两个环境）：%s vs %s"
        % (side_a["os_label"], side_b["os_label"]),
    )
    for party in PARTIES:
        for side, view in (("a", side_a), ("b", side_b)):
            receipt = view["parties"][party]["receipt"]
            check(
                "same_wheel_%s_%s" % (side, party),
                receipt["identity"]["artifact"]["sha256"] == facts["wheel"]["sha256"],
                "回执整件 sha 与 bundle wheel 一致",
            )
            check(
                "same_manifest_%s_%s" % (side, party),
                receipt["identity"]["manifest"]["sha256"] == facts["manifest_sha256"],
                "回执 identity.manifest.sha256 与 bundle manifest 一致",
            )
            check(
                "same_profile_%s_%s" % (side, party),
                receipt["identity"]["profile"]["sha256"] == facts["profile_sha256"],
                "回执 identity.profile.sha256 与 bundle profile 一致",
            )
            check(
                "digest_self_consistent_%s_%s" % (side, party),
                receipt["receipt_digest"] == contract.receipt_digest(receipt),
                "receipt_digest 与自身 identity+coverage+findings+result 自洽",
            )
            verify = view["parties"][party]["verify"]
            check(
                "verify_match_%s_%s" % (side, party),
                verify["comparison"]["status"] == "match" and verify["exit_code"] == EXIT_OK,
                "comparison=%s rc=%s" % (verify["comparison"]["status"], verify["exit_code"]),
            )
            check(
                "verify_recompute_consistent_%s_%s" % (side, party),
                verify["recompute"]["status"] == receipt["status"],
                "recompute.status=%s / receipt.status=%s"
                % (verify["recompute"]["status"], receipt["status"]),
            )

    # ② cross-party：party 不进 receipt_digest，所以同一侧两张回执摘要必须相等
    digests = {
        (side, party): view["parties"][party]["receipt"]["receipt_digest"]
        for side, view in (("a", side_a), ("b", side_b))
        for party in PARTIES
    }
    check(
        "cross_party_digest_equal",
        len(set(digests.values())) == 1,
        "四张回执的 receipt_digest：%s" % json.dumps(
            {"%s/%s" % key: value for key, value in sorted(digests.items())}, sort_keys=True
        ),
    )

    # ③ 同 party 逐槽对照（sender 对 sender、receiver 对 receiver）
    slot_total = 0
    mismatches = []
    for party in PARTIES:
        left = side_a["parties"][party]["receipt"]
        right = side_b["parties"][party]["receipt"]
        for sequence, (kind, field, left_value, right_value) in enumerate(_semantic_slots(left, right)):
            slot_total += 1
            if left_value != right_value:
                mismatches.append(
                    {
                        "sequence": sequence,
                        "party": party,
                        "kind": kind,
                        "field": field,
                        "left_value": left_value,
                        "right_value": right_value,
                    }
                )

    sides = {
        "a": {
            "os_label": side_a["os_label"],
            "parties": {party: _party_facts(side_a, party) for party in PARTIES},
        },
        "b": {
            "os_label": side_b["os_label"],
            "parties": {party: _party_facts(side_b, party) for party in PARTIES},
        },
    }

    # ④ 观测值（不作为失败判据）：同 party 的回执/verify 文件是否逐字节相同。
    observed = {
        "receipt_bytes_equal": {},
        "verify_bytes_equal": {},
    }
    for party in PARTIES:
        left = side_a["parties"][party]
        right = side_b["parties"][party]
        observed["receipt_bytes_equal"][party] = (
            left["receipt_path"].read_bytes() == right["receipt_path"].read_bytes()
        )
        observed["verify_bytes_equal"][party] = (
            left["verify_path"].read_bytes() == right["verify_path"].read_bytes()
        )

    first = mismatches[0] if mismatches else None
    failed_checks = [item for item in checks if not item["ok"]]
    match = not mismatches and not failed_checks

    semantics = {
        "schema": SEMANTICS_SCHEMA,
        "delivery_id": delivery,
        "bundle": facts,
        "sides": sides,
        "checks": checks,
        "slot_total": slot_total,
        "mismatch_count": len(mismatches),
        "mismatches": mismatches,
        "first_divergence": first,
        "observed": observed,
        "match": match,
    }
    target = out / "semantics.json"
    digest = _write_json(target, semantics)

    print("compare  :: %s" % delivery)
    print("sides    :: a=%s b=%s" % (side_a["os_label"], side_b["os_label"]))
    print("digest   :: %s" % digests[("a", "sender")])
    print("slots    :: %d 个槽位，%d 处不等" % (slot_total, len(mismatches)))
    print("checks   :: %d/%d 通过" % (len(checks) - len(failed_checks), len(checks)))
    for item in failed_checks:
        print("FAIL     :: %s — %s" % (item["id"], item["detail"]))
    if first is not None:
        print(
            "first    :: sequence=%d party=%s kind=%s field=%s\n           left=%s\n           right=%s"
            % (
                first["sequence"],
                first["party"],
                first["kind"],
                first["field"],
                json.dumps(first["left_value"], ensure_ascii=False, sort_keys=True),
                json.dumps(first["right_value"], ensure_ascii=False, sort_keys=True),
            )
        )
    print("observed :: receipt_bytes_equal=%s verify_bytes_equal=%s"
          % (observed["receipt_bytes_equal"], observed["verify_bytes_equal"]))
    print("semantics:: sha256=%s" % digest)
    print("out      :: %s" % target.name)
    return EXIT_OK if match else EXIT_FAIL


# ── caveat（rejected 回执口径）──────────────────────────────────────────────
def _corrupt_entry_hash(profile: dict) -> tuple:
    """把第一个必需条目的期望 hash 改坏一位：仍是合法 sha256 形状，但与该工件不符。"""
    rows = profile["scope"]["required_entries"]
    if not rows:
        raise UsageError("profile 没有必需条目，无法构造 rejected 回执")
    original = rows[0]["sha256"]
    replacement = ("0" if original[0] != "0" else "1") + original[1:]
    rows[0]["sha256"] = replacement
    return rows[0]["path"], original, replacement


def cmd_caveat(args) -> int:
    bundle = _discover_bundle(args.bundle)
    facts = _bundle_facts(bundle)
    delivery = facts["delivery_id"]
    out = Path(args.out) / "caveat"
    out.mkdir(parents=True, exist_ok=True)

    # 只改**副本**：bundle 里的 profile 一个字节都不动。
    profile = _read_json(bundle["profile_path"], "profile")
    path, original, replacement = _corrupt_entry_hash(profile)
    contract.validate_profile(profile)
    tampered_profile_path = out / ("%s.profile.json" % delivery)
    _write_json(tampered_profile_path, profile)

    receipt_dir = out / "receipt"
    rc_accept = _run_product(
        [
            "pack", "accept",
            "--artifact", bundle["wheel"],
            "--manifest", bundle["manifest_path"],
            "--profile", tampered_profile_path,
            "--out", receipt_dir,
            "--party", "sender",
        ]
    )
    receipt_path = receipt_dir / ("%s.receipt.json" % delivery)
    receipt = _read_json(receipt_path, "caveat receipt")
    contract.validate_receipt(receipt)

    verify_dir = out / "verify"
    rc_verify = _run_product(
        [
            "receipt", "verify",
            "--artifact", bundle["wheel"],
            "--manifest", bundle["manifest_path"],
            "--profile", tampered_profile_path,
            "--receipt", receipt_path,
            "--out", verify_dir,
            "--party-id", "sender",
        ]
    )
    verify_path = verify_dir / ("%s.verify.json" % delivery)
    verify = _read_json(verify_path, "caveat verify")
    contract.validate_verify(verify)

    comparison = verify["comparison"]["status"]
    recompute = verify["recompute"]["status"]
    receipt_status = receipt["status"]

    assertions = []

    def expect(identifier: str, ok: bool, detail: str) -> None:
        assertions.append({"id": identifier, "ok": bool(ok), "detail": detail})

    expect("receipt_rejected", receipt_status == "rejected", "回执状态=%s" % receipt_status)
    expect("accept_rc1", rc_accept == EXIT_FAIL, "pack accept 退出码=%d" % rc_accept)
    expect("verify_comparison_match", comparison == "match", "comparison=%s" % comparison)
    expect("verify_rc0", rc_verify == EXIT_OK and verify["exit_code"] == EXIT_OK,
           "receipt verify 退出码=%d（verify.exit_code=%d）" % (rc_verify, verify["exit_code"]))
    expect("recompute_rejected", recompute == "rejected", "recompute.status=%s" % recompute)
    expect("receipt_ref_rejected", verify["receipt_ref"]["status"] == "rejected",
           "receipt_ref.status=%s" % verify["receipt_ref"]["status"])
    expect("no_first_divergence", verify["comparison"]["first_divergence"] is None,
           "first_divergence=%s" % json.dumps(verify["comparison"]["first_divergence"]))
    expect(
        "match_is_not_accepted",
        not (comparison == "match" and receipt_status == "accepted"),
        "verify match 只表示被核回执被准确复现；本例回执=%s、recompute=%s"
        % (receipt_status, recompute),
    )

    failed = [item for item in assertions if not item["ok"]]
    summary = {
        "schema": CAVEAT_SCHEMA,
        "delivery_id": delivery,
        "purpose": (
            "verify 的 comparison=match 与 rc0 只表示「被核回执被准确复现」，"
            "不表示工件 accepted；回执 result.status 与 recompute.status 仍是 rejected。"
        ),
        "bundle": facts,
        "tamper": {
            "where": "profile.scope.required_entries[0].sha256",
            "path": path,
            "original_sha256": original,
            "replacement_sha256": replacement,
        },
        "receipt": {
            "file": _posix(receipt_path, out),
            "sha256": _file_sha256(receipt_path),
            "receipt_digest": receipt["receipt_digest"],
            "result_status": receipt_status,
            "exit_code": rc_accept,
        },
        "verify": {
            "file": _posix(verify_path, out),
            "sha256": _file_sha256(verify_path),
            "comparison": comparison,
            "recompute_status": recompute,
            "mismatch_count": verify["comparison"]["mismatch_count"],
            "first_divergence": verify["comparison"]["first_divergence"],
            "exit_code": verify["exit_code"],
        },
        "assertions": assertions,
        "ok": not failed,
    }
    digest = _write_json(out / "summary.json", summary)

    print("caveat   :: %s" % delivery)
    print("tamper   :: %s -> %s (%s)" % (original[:12], replacement[:12], path))
    print("receipt  :: result.status=%s rc=%d" % (receipt_status, rc_accept))
    print("verify   :: comparison=%s rc=%d" % (comparison, rc_verify))
    print("recompute:: status=%s" % recompute)
    for item in assertions:
        print("assert   :: %-24s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
    print("summary  :: sha256=%s" % digest)
    if failed:
        raise AssertionFailed("；".join(item["detail"] for item in failed))
    return EXIT_OK


# ── CLI ────────────────────────────────────────────────────────────────────
def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="r2_double_env",
        description="R2.2a 双环境验收 harness：profile / accept / compare / caveat",
    )
    subparsers = parser.add_subparsers(dest="mode")

    profile_parser = subparsers.add_parser("profile", help="由 manifest 生成 acceptance-profile")
    profile_parser.add_argument("--manifest", required=True, help="pack inspect 产出的 manifest")
    profile_parser.add_argument("--wheel", required=True, help="同一份真实 wheel（用于字节交叉校验）")
    profile_parser.add_argument("--out", required=True, help="输出目录（只写 <delivery>.profile.json）")

    accept_parser = subparsers.add_parser("accept", help="出一张回执并重验它（单侧）")
    accept_parser.add_argument("--bundle", required=True, help="bundle 目录（dist/ + artifacts/）")
    accept_parser.add_argument("--out", required=True, help="输出目录（只写 <party>/ 与 <party>.summary.json）")
    accept_parser.add_argument("--party", required=True, choices=PARTIES, help="本回执由哪一侧生成")
    accept_parser.add_argument("--os-label", default="local", help="环境标签（写进 summary，用于区分两侧）")

    compare_parser = subparsers.add_parser("compare", help="逐槽对照两侧回执语义与 verify 结论")
    compare_parser.add_argument("--receipt-a", required=True, help="A 侧产物目录（含 sender/, receiver/）")
    compare_parser.add_argument("--receipt-b", required=True, help="B 侧产物目录（含 sender/, receiver/）")
    compare_parser.add_argument("--bundle", required=True, help="bundle 目录（核对两侧读的是同一份字节）")
    compare_parser.add_argument("--out", required=True, help="输出目录（只写 semantics.json）")

    caveat_parser = subparsers.add_parser("caveat", help="rejected 回执口径：verify match+rc0 但结果 rejected")
    caveat_parser.add_argument("--bundle", required=True, help="bundle 目录（dist/ + artifacts/）")
    caveat_parser.add_argument("--out", required=True, help="输出目录（只写 caveat/）")
    return parser


def main(argv=None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.mode is None:
        parser.print_help()
        return EXIT_USAGE
    handlers = {
        "profile": cmd_profile,
        "accept": cmd_accept,
        "compare": cmd_compare,
        "caveat": cmd_caveat,
    }
    try:
        return handlers[args.mode](args)
    except UsageError as exc:
        print("输入不合法：%s" % exc, file=sys.stderr)
        return EXIT_USAGE
    except AssertionFailed as exc:
        print("断言失败：%s" % exc, file=sys.stderr)
        return EXIT_FAIL


if __name__ == "__main__":
    raise SystemExit(main())
