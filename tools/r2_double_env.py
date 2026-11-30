#!/usr/bin/env python3
"""R2.2a/R2.2b 双环境验收 harness：同一份真实 wheel 在两个独立 CI runner 各自出回执，
再在第三环境对照；R2.2b 在同一份字节上补允许噪声 / 真实差异 / 读取器缺口负控。

七个模式（都是**装配**，不是第二套判定逻辑）：

    profile --manifest <json> --wheel <whl> --out <dir>
        由真实 wheel 的 manifest 生成 acceptance-profile（`byteproof.r2.profile/1`）。
    accept  --bundle <dir> --out <dir> --party sender|receiver [--os-label <label>]
        调产品 `pack accept` 出回执，再调 `receipt verify` 重验该回执；写本侧 summary。
    compare --receipt-a <dir> --receipt-b <dir> --bundle <dir> --out <dir>
        逐槽对照两侧（同 party）回执语义 + 两侧 verify 结论；实质差异 exit 1。
    caveat  --bundle <dir> --out <dir>
        构造一份**准确复现的 rejected 回执**并重验，锁定
        “verify `match` + rc0 ≠ 工件 accepted”。
    noise   --bundle <dir> --out <dir> [--os-label <label>]
        同一份真实 wheel 的**仅容器元数据噪声**副本（条目 mtime +1h，内容与 RECORD 不动）：
        `--baseline` 原 wheel 下 budget `["T1"]` 必 accepted、budget `[]` 必
        `drift-unbudgeted` rejected；两种 profile 的 rc/findings 逐格记录。
    diff    --bundle <dir> --out <dir> [--entry <path>]
        对一个**必需条目**改 1 字节并同步 RECORD 的副本：原 profile 下必 rejected，
        定位到 path/entry/field；rejected 回执的重验必 `match` + rc0 + recompute rejected。
    gaps    --bundle <dir> --out <dir>
        读取器失败 / 覆盖缺口负控：截断容器、损坏成员、tar/tar.gz、未接通器官、
        工件缺 profile 必需条目 —— 逐项记录实际 rc/状态，任何一项 accepted 即失败。

边界（写在这里，免得被当成独立验证器）：

1. **它是 harness，不是独立验证器**：回执由产品 `pack accept` 生成，重验由产品
   `receipt verify` 生成；本脚本只做装配、取数、逐槽对照与断言。任何“判定”都以产品
   自己的输出为准，脚本不自立口径。
2. **只读输入**：wheel / manifest / profile 一律只读（含 caveat 模式：被改坏的是
   profile 的**副本**，落在 `--out` 里，不进 bundle）。noise / diff / gaps 的工件副本
   同样只落在 `--out`：**不二次构建 wheel**，只做字节级取证副本。
3. **只写 `--out`**：不写仓库、不写 bundle、不写系统临时目录。
4. **确定性**：不写时间戳/主机名/绝对路径；同一输入双跑字节一致（`sort_keys` + `\n`）。
5. **不冒充第二环境**：真正证明“两个干净环境”的是 workflow 里两个独立 runner 的
   job 结论与 run id；本脚本只对照两边产物。
6. **不越界判定**：`noise` / `diff` / `gaps` 只断言**产品自己给出的三态与定位**；
   带 `--baseline` 的回执不可由 `receipt verify` 复现（verify 不接 baseline，R2.1b
   已登记的边界）——本脚本把它记成边界，不冒充 `match`。

bundle 目录形状（由 `.github/workflows/r2-double-env.yml` 的 build job 产出）：

    <bundle>/
      dist/<wheel>                              真实 wheel（只由 build job 构建一次）
      artifacts/<delivery>.manifest.json        pack inspect 产出
      artifacts/<delivery>.profile.json         本脚本 profile 模式产出

退出码：``0`` 通过 / ``1`` 断言或对照失败 / ``2`` 用法或输入不合法。
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import datetime
import gzip
import hashlib
import io
import json
import sys
import tarfile
import zipfile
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
NOISE_SCHEMA = "byteproof.r2.double-env.noise/1"
DIFF_SCHEMA = "byteproof.r2.double-env.diff/1"
GAPS_SCHEMA = "byteproof.r2.double-env.gaps/1"

#: 噪声位移：只动 zip 条目的 mtime（容器元数据），内容与 RECORD 一个字节都不动。
NOISE_SHIFT_HOURS = 1
NOISE_FACT = "zip.mtime"
NOISE_CLASS = "T1"

#: 覆盖缺口负控里“工件中不存在”的条目（只出现在 profile，不写进任何工件）。
GAP_ENTRY = "byteproof/gap/not-in-artifact.py"

#: 未接通的核心器官（R2.1c 只接通 artifact-drift / config-drift）。
GAP_ORGAN = "merge-fidelity"
GAP_ADAPTER = "merge-fidelity.tree-facts/1"

#: 带 --baseline 的回执不能被 receipt verify 复现（verify 不接 --baseline，R2.1b §7.4）。
BASELINE_VERIFY_BOUNDARY = (
    "receipt verify 只以 artifact+profile 为语义输入、不接 --baseline（R2.1b 边界 §7.4）："
    "带 --baseline 的回执会以 comparison=mismatch 出现。噪声 T1 回执的验收结论以 pack accept "
    "为准；verify 的 mismatch 作为已登记边界记录，不冒充 match。"
)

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
#: 产品契约违约（rc3）：只在负控里记录“为什么连回执都没产出”。
EXIT_CONTRACT = 3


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


# ── R2.2b：取证副本与负控 ──────────────────────────────────────────────────
#: tar 负控的固定 mtime（2026-01-02T03:04:05Z；不留构建时刻）。
TAR_MTIME = 1767222245

#: 覆盖缺口负控里“工件中不存在”的必需条目行（只写进 profile 副本）。
GAP_ENTRY_ROW = {
    "path": GAP_ENTRY,
    "sha256": "0" * 64,
    "reason": "覆盖缺口负控：profile 要求一个不在工件里的条目",
}

#: 未接通器官的必需器官行（能过 profile 形状校验，但产品没有适配器）。
GAP_AUDITOR_ROW = {
    "organ": GAP_ORGAN,
    "version": "1",
    "required": True,
    "input_adapter": GAP_ADAPTER,
    "required_checks": ["merge-t1"],
}


class _Checks:
    """确定性的断言账本：每项 ``{id, ok, detail}``，任一不成立本模式 exit 1。"""

    def __init__(self):
        self.items = []

    def add(self, identifier: str, ok: bool, detail: str) -> None:
        self.items.append({"id": identifier, "ok": bool(ok), "detail": detail})

    @property
    def failed(self):
        return [item for item in self.items if not item["ok"]]

    @property
    def ok(self):
        return not self.failed


def _deep_copy(payload):
    return json.loads(json.dumps(payload, ensure_ascii=False))


def _first_line(text: str) -> str:
    for line in text.splitlines():
        line = line.strip()
        if line:
            return line
    return ""


def _run_product_captured(argv) -> tuple:
    """调产品 CLI 并捕获输出（负控要记录产品的实际报错文本，不能只记 rc）。"""
    stdout, stderr = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        rc = product_main([str(item) for item in argv])
    return rc, stdout.getvalue(), stderr.getvalue()


def _display(parts) -> str:
    return " ".join(str(part) for part in parts)


def _input_label(path, out_root, bundle_root) -> str:
    """命令回显里的输入标签：输出目录内用相对路径、bundle 内用 ``bundle/`` 前缀。

    绝不把本机绝对路径写进 summary（同 ``_posix`` 的纪律）。
    """
    path = Path(path).resolve()
    for base, prefix in ((Path(out_root).resolve(), ""), (Path(bundle_root).resolve(), "bundle/")):
        try:
            return prefix + path.relative_to(base).as_posix()
        except ValueError:
            continue
    return path.name


def _shift_datetime(date_time, hours: int) -> tuple:
    """zip 条目时间平移；超出 zip 允许年份（1980–2107）就按输入不合法停（不猜）。"""
    if not hours:
        return tuple(date_time)[:6]
    try:
        moment = datetime.datetime(*tuple(date_time)[:6]) + datetime.timedelta(hours=hours)
    except ValueError as exc:
        raise UsageError("条目时间不合法（%s）：%r" % (exc, tuple(date_time)))
    if not 1980 <= moment.year <= 2107:
        raise UsageError("时间平移后超出 zip 年份范围：%r -> %s" % (tuple(date_time), moment))
    return (moment.year, moment.month, moment.day, moment.hour, moment.minute, moment.second)


def _record_name(names) -> str:
    """wheel 里唯一的 ``<dist-info>/RECORD``；不唯一就是输入不合法（不猜哪一份）。"""
    candidates = sorted(
        name for name in names if name.endswith(".dist-info/RECORD") and name.count("/") == 1
    )
    if len(candidates) != 1:
        raise UsageError("工件里 RECORD 不唯一或缺失：%s" % (candidates or "<none>"))
    return candidates[0]


def _read_wheel_payloads(path: Path) -> dict:
    with zipfile.ZipFile(str(path), "r") as archive:
        return {info.filename: archive.read(info) for info in archive.infolist()}


def _wheel_content(source: Path, target: Path) -> dict:
    """两份 wheel 的条目内容对照：只回答“内容字节变没变”，不回答容器事实。"""
    left = _read_wheel_payloads(source)
    right = _read_wheel_payloads(target)
    left_hashes = {name: hashlib.sha256(data).hexdigest() for name, data in left.items()}
    right_hashes = {name: hashlib.sha256(data).hexdigest() for name, data in right.items()}
    changed = sorted(name for name in left_hashes if name in right_hashes and left_hashes[name] != right_hashes[name])
    record = _record_name(left)
    return {
        "entries_total": len(left),
        "entries_equal": left_hashes == right_hashes,
        "content_changed": changed,
        "missing_paths": sorted(set(left_hashes) - set(right_hashes)),
        "added_paths": sorted(set(right_hashes) - set(left_hashes)),
        "record_path": record,
        "record_bytes_equal": left.get(record) == right.get(record),
    }


def _rebuild_wheel(source: Path, target: Path, *, mtime_shift_hours: int = 0, replacements=None) -> Path:
    """按**原条目顺序**重打包：只按需平移 ``date_time`` / 替换指定条目字节。

    保真项：条目名、顺序、压缩类型、``external_attr`` / ``create_system`` /
    ``internal_attr`` / ``comment`` / ``extra``；目录条目仍按目录写。
    """
    source, target = Path(source), Path(target)
    replacements = dict(replacements or {})
    payloads = _read_wheel_payloads(source)
    unknown = sorted(set(replacements) - set(payloads))
    if unknown:
        raise UsageError("替换目标不在工件中：%s" % ", ".join(unknown))
    with zipfile.ZipFile(str(source), "r") as archive:
        infos = archive.infolist()
    target.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(str(target), "w", zipfile.ZIP_DEFLATED, allowZip64=True) as archive:
        for info in infos:
            clone = zipfile.ZipInfo(info.filename, date_time=_shift_datetime(info.date_time, mtime_shift_hours))
            clone.compress_type = info.compress_type
            clone.external_attr = info.external_attr
            clone.internal_attr = info.internal_attr
            clone.create_system = info.create_system
            clone.comment = info.comment
            clone.extra = info.extra
            archive.writestr(clone, replacements.get(info.filename, payloads[info.filename]))
    return target


def _tamper_entry(source: Path, target: Path, entry_path: str) -> dict:
    """把**一个条目**改 1 字节并同步 RECORD（其余条目字节与顺序不变）。"""
    payloads = _read_wheel_payloads(source)
    if entry_path not in payloads:
        raise UsageError("条目不在工件中：%s" % entry_path)
    original = payloads[entry_path]
    if not original:
        raise UsageError("条目为空，无法改 1 字节：%s" % entry_path)
    tampered = bytes([original[0] ^ 0x01]) + original[1:]
    record = _record_name(payloads)
    text = payloads[record].decode("utf-8")
    trailing = text.endswith("\n")
    lines = (text[:-1] if trailing else text).split("\n")
    matched = 0
    for index, line in enumerate(lines):
        if line.split(",", 1)[0] != entry_path:
            continue
        digest = base64.urlsafe_b64encode(hashlib.sha256(tampered).digest()).decode("ascii").rstrip("=")
        lines[index] = "%s,sha256=%s,%d" % (entry_path, digest, len(tampered))
        matched += 1
    if matched != 1:
        raise UsageError("RECORD 里目标条目行数不是 1（%d）：%s" % (matched, entry_path))
    updated_record = ("\n".join(lines) + ("\n" if trailing else "")).encode("utf-8")
    _rebuild_wheel(
        source,
        target,
        replacements={entry_path: tampered, record: updated_record},
    )
    content = _wheel_content(source, target)
    return {
        "entry": entry_path,
        "record": record,
        "old_sha256": hashlib.sha256(original).hexdigest(),
        "new_sha256": hashlib.sha256(tampered).hexdigest(),
        "old_size": len(original),
        "new_size": len(tampered),
        "changed_paths": content["content_changed"],
        "record_bytes_replaced": payloads[record] != updated_record,
        "record_rows": len([line for line in lines if line.strip()]),
    }


def _truncate_copy(source: Path, target: Path, drop: int = 300) -> Path:
    """尾部截断：连 EOCD 一起切掉，读取器必须按“输入不合法”拒收。"""
    data = Path(source).read_bytes()
    keep = max(1, len(data) - drop)
    target = Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data[:keep])
    return target


def _corrupt_member(source: Path, target: Path) -> dict:
    """把**一个条目的压缩数据**改 1 字节（不动中央目录）：读取器必须登记未读区域。"""
    source, target = Path(source), Path(target)
    raw = bytearray(source.read_bytes())
    payloads = _read_wheel_payloads(source)
    record = _record_name(payloads)
    with zipfile.ZipFile(str(source), "r") as archive:
        candidates = [
            info
            for info in archive.infolist()
            if not info.filename.endswith("/")
            and info.filename != record
            and info.compress_size >= 200
        ]
    if not candidates:
        raise UsageError("工件里没有足够大的条目可做损坏负控")
    victim = max(candidates, key=lambda info: (info.compress_size, info.filename))
    offset = victim.header_offset
    name_len = int.from_bytes(raw[offset + 26 : offset + 28], "little")
    extra_len = int.from_bytes(raw[offset + 28 : offset + 30], "little")
    position = offset + 30 + name_len + extra_len + victim.compress_size // 2
    if not 0 <= position < len(raw):
        raise UsageError("损坏负控的字节位置越界：%d" % position)
    raw[position] ^= 0xFF
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(bytes(raw))
    return {
        "entry": victim.filename,
        "byte_position": position,
        "compressed_size": victim.compress_size,
        "record_path": record,
    }


def _write_tar_pair(source: Path, tar_path: Path, gz_path: Path) -> int:
    """由真实 wheel 的条目字节生成 tar / tar.gz（同一组条目，不是合成 JSON）。"""
    payloads = _read_wheel_payloads(source)

    def build(handle) -> None:
        with tarfile.open(fileobj=handle, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for name in payloads:
                info = tarfile.TarInfo(name)
                info.mtime = TAR_MTIME
                info.mode = 0o644
                data = payloads[name]
                if name.endswith("/"):
                    info.type = tarfile.DIRTYPE
                    info.size = 0
                    archive.addfile(info)
                else:
                    info.size = len(data)
                    archive.addfile(info, io.BytesIO(data))

    tar_path, gz_path = Path(tar_path), Path(gz_path)
    tar_path.parent.mkdir(parents=True, exist_ok=True)
    with tar_path.open("wb") as handle:
        build(handle)
    with gz_path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as stream:
            build(stream)
    return len(payloads)


def _profile_variant(
    profile: dict,
    *,
    budget=None,
    metadata_facts=None,
    required_auditors=None,
    extra_entries=(),
) -> dict:
    """在 profile **副本**上换允许差/器官/条目，并用产品校验器确认仍合法。"""
    variant = _deep_copy(profile)
    allowances = variant["allowances"]
    if budget is not None:
        allowances["budget"] = list(budget)
    if metadata_facts is not None:
        allowances["metadata_facts"] = [dict(row) for row in metadata_facts]
    if required_auditors is not None:
        variant["scope"]["required_auditors"] = _deep_copy(list(required_auditors))
    if extra_entries:
        variant["scope"]["required_entries"].extend(_deep_copy(list(extra_entries)))
    contract.validate_profile(variant)
    return variant


def _inspect_once(delivery: str, artifact, out_dir, source_label=None, build_command=None):
    argv = ["pack", "inspect", "--artifact", artifact, "--delivery-id", delivery, "--out", out_dir]
    if source_label is not None:
        argv += ["--source-label", source_label]
    if build_command is not None:
        argv += ["--build-command", build_command]
    rc, _, stderr = _run_product_captured(argv)
    path = Path(out_dir) / ("%s.manifest.json" % delivery)
    manifest = None
    if path.is_file():
        manifest = _read_json(path, "manifest")
        contract.validate_manifest(manifest)
    return rc, manifest, path, _first_line(stderr)


def _accept_once(delivery, artifact, manifest_path, profile_path, out_dir, *, baseline=None, party="sender"):
    argv = [
        "pack", "accept",
        "--artifact", artifact,
        "--manifest", manifest_path,
        "--profile", profile_path,
        "--out", out_dir,
        "--party", party,
    ]
    if baseline is not None:
        argv += ["--baseline", baseline]
    rc, _, stderr = _run_product_captured(argv)
    path = Path(out_dir) / ("%s.receipt.json" % delivery)
    receipt = None
    if path.is_file():
        receipt = _read_json(path, "receipt")
        contract.validate_receipt(receipt)
    return rc, receipt, path, _first_line(stderr)


def _verify_once(delivery, artifact, manifest_path, profile_path, receipt_path, out_dir, party_id="verifier"):
    argv = [
        "receipt", "verify",
        "--artifact", artifact,
        "--manifest", manifest_path,
        "--profile", profile_path,
        "--receipt", receipt_path,
        "--out", out_dir,
        "--party-id", party_id,
    ]
    rc, _, stderr = _run_product_captured(argv)
    path = Path(out_dir) / ("%s.verify.json" % delivery)
    verify = None
    if path.is_file():
        verify = _read_json(path, "verify")
        contract.validate_verify(verify)
    return rc, verify, path, _first_line(stderr)


def _finding_rule_counts(receipt: dict) -> dict:
    counts = {}
    for finding in receipt["findings"]:
        key = "%s:%s" % (finding["rule_id"], finding["severity"])
        counts[key] = counts.get(key, 0) + 1
    return dict(sorted(counts.items()))


def _finding_locations(receipt: dict) -> list:
    rows = []
    for finding in receipt["findings"]:
        location = finding.get("location") or {}
        rows.append(
            {
                "rule_id": finding["rule_id"],
                "severity": finding["severity"],
                "blocking": finding["blocking"],
                "path": location.get("path"),
                "field": location.get("field"),
            }
        )
    return sorted(rows, key=lambda row: _canonical(row))


def _artifact_facts(path: Path, root: Path) -> dict:
    return {
        "file": _posix(Path(path), Path(root)),
        "filename": Path(path).name,
        "size_bytes": Path(path).stat().st_size,
        "sha256": _file_sha256(Path(path)),
    }


def _case_block(rc: int, receipt, receipt_path: Path, stderr: str, root: Path) -> dict:
    block = {"rc": rc, "stderr": stderr}
    if receipt is not None:
        block["receipt"] = {
            "file": _posix(receipt_path, root),
            "sha256": _file_sha256(receipt_path),
            "receipt_digest": receipt["receipt_digest"],
            "status": receipt["status"],
            "exit_code": receipt["exit_code"],
        }
        block["result"] = receipt["result"]
        block["findings_by_rule"] = _finding_rule_counts(receipt)
        block["findings"] = _finding_locations(receipt)
    return block


def _verify_block(rc: int, verify, verify_path: Path, stderr: str, root: Path) -> dict:
    block = {"rc": rc, "stderr": stderr}
    if verify is not None:
        block["verify"] = {
            "file": _posix(verify_path, root),
            "sha256": _file_sha256(verify_path),
            "comparison": verify["comparison"]["status"],
            "mismatch_count": verify["comparison"]["mismatch_count"],
            "first_divergence": verify["comparison"]["first_divergence"],
            "recompute_status": verify["recompute"]["status"],
            "recompute_finding_counts": verify["recompute"]["finding_counts"],
            "receipt_status": verify["receipt_ref"]["status"],
            "exit_code": verify["exit_code"],
        }
    return block


# ── noise：允许噪声不误报 ──────────────────────────────────────────────────
def cmd_noise(args) -> int:
    bundle = _discover_bundle(args.bundle)
    facts = _bundle_facts(bundle)
    delivery = facts["delivery_id"]
    out = Path(args.out)
    root = out / "noise"
    root.mkdir(parents=True, exist_ok=True)

    original = bundle["wheel"]
    noisy_path = _rebuild_wheel(
        original, root / "work" / original.name, mtime_shift_hours=NOISE_SHIFT_HOURS
    )
    content = _wheel_content(original, noisy_path)
    noisy_sha = _file_sha256(noisy_path)

    profile = _read_json(bundle["profile_path"], "profile")
    source_label = bundle["manifest"]["derived_from"]["source"]
    build_command = bundle["manifest"]["derived_from"]["build_command"]
    rc_inspect, noise_manifest, noise_manifest_path, inspect_stderr = _inspect_once(
        delivery, noisy_path, root / "inspect", source_label, build_command
    )

    profile_t1 = _profile_variant(
        profile,
        budget=[NOISE_CLASS],
        metadata_facts=[{"fact": NOISE_FACT, "class": NOISE_CLASS}],
    )
    profile_empty = _profile_variant(profile, budget=[], metadata_facts=[])
    profile_t1_path = root / "profiles" / "t1" / ("%s.profile.json" % delivery)
    profile_empty_path = root / "profiles" / "empty" / ("%s.profile.json" % delivery)
    _write_json(profile_t1_path, profile_t1)
    _write_json(profile_empty_path, profile_empty)

    checks = _Checks()
    checks.add(
        "noise_content_unchanged",
        not content["content_changed"]
        and not content["missing_paths"]
        and not content["added_paths"]
        and content["entries_equal"],
        "条目内容 sha256 全部相等（entries=%d，changed=%s）"
        % (content["entries_total"], json.dumps(content["content_changed"], ensure_ascii=False)),
    )
    checks.add(
        "noise_record_unchanged",
        content["record_bytes_equal"],
        "RECORD 字节不变：%s" % content["record_path"],
    )
    checks.add(
        "noise_artifact_bytes_differ",
        noisy_sha != facts["wheel"]["sha256"],
        "容器字节已变（sha256 %s -> %s），但内容字节未变" % (facts["wheel"]["sha256"][:12], noisy_sha[:12]),
    )
    checks.add(
        "noise_inspect_complete",
        rc_inspect == EXIT_OK
        and noise_manifest is not None
        and noise_manifest["coverage"]["status"] == "complete"
        and noise_manifest["format_facts"]["wheel.record_verified"] is True,
        "pack inspect rc=%d coverage=%s"
        % (rc_inspect, None if noise_manifest is None else noise_manifest["coverage"]["status"]),
    )

    cases = {}
    if noise_manifest is None:
        checks.add("noise_manifest_published", False, "噪声副本没有产出合法 manifest：%s" % inspect_stderr)
        summary = {
            "schema": NOISE_SCHEMA,
            "delivery_id": delivery,
            "os_label": args.os_label,
            "inputs": facts,
            "noise": {
                "mtime_shift_hours": NOISE_SHIFT_HOURS,
                "artifact": dict(_artifact_facts(noisy_path, root), original_sha256=facts["wheel"]["sha256"],
                                 entries_total=content["entries_total"], content_changed=content["content_changed"],
                                 record_bytes_equal=content["record_bytes_equal"]),
                "inspect": {"rc": rc_inspect, "stderr": inspect_stderr, "manifest": None},
            },
            "cases": cases,
            "checks": checks.items,
            "boundaries": {"baseline_receipt_verify": BASELINE_VERIFY_BOUNDARY},
            "ok": False,
        }
        digest = _write_json(root / "summary.json", summary)
        print("noise    :: %s" % delivery)
        for item in checks.items:
            print("check    :: %-34s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
        print("summary  :: sha256=%s" % digest)
        raise AssertionFailed("；".join(item["detail"] for item in checks.failed))

    def accept_case(name, profile_path, baseline):
        accept_dir = root / name / "accept"
        rc, receipt, receipt_path, stderr = _accept_once(
            delivery, noisy_path, noise_manifest_path, profile_path, accept_dir, baseline=baseline
        )
        cmd = _display(
            [
                "byteproof pack accept --artifact", _input_label(noisy_path, out, bundle["dir"]),
                "--manifest", _input_label(noise_manifest_path, out, bundle["dir"]),
                "--profile", _input_label(profile_path, out, bundle["dir"]),
                "--out", _input_label(accept_dir, out, bundle["dir"]),
            ]
            + ([] if baseline is None else ["--baseline", _input_label(baseline, out, bundle["dir"])])
        )
        block = _case_block(rc, receipt, receipt_path, stderr, root)
        block["cmd"] = cmd
        return rc, receipt, receipt_path, block

    # ① 同一噪声，budget 允许 T1：必须 accepted，且只有 warn/info。
    rc_t1, receipt_t1, receipt_t1_path, cases["t1_baseline"] = accept_case(
        "t1-baseline", profile_t1_path, original
    )
    t1_rows = [item for item in receipt_t1["findings"] if item["rule_id"] == "drift-t1"] if receipt_t1 else []
    unbudgeted_t1 = (
        [item for item in receipt_t1["findings"] if item["rule_id"] == "drift-unbudgeted"] if receipt_t1 else []
    )
    checks.add(
        "t1_budget_accepted",
        receipt_t1 is not None and receipt_t1["status"] == "accepted" and rc_t1 == EXIT_OK,
        "status=%s rc=%d" % (None if receipt_t1 is None else receipt_t1["status"], rc_t1),
    )
    checks.add(
        "t1_noise_is_warn_not_error",
        len(t1_rows) == content["entries_total"]
        and all(item["severity"] == "warn" and not item["blocking"] for item in t1_rows),
        "drift-t1 %d 条 / 条目 %d，severity=%s"
        % (len(t1_rows), content["entries_total"], sorted({item["severity"] for item in t1_rows})),
    )
    checks.add(
        "t1_no_unbudgeted",
        not unbudgeted_t1,
        "drift-unbudgeted=%d" % len(unbudgeted_t1),
    )
    checks.add(
        "t1_no_blocking",
        receipt_t1 is not None
        and receipt_t1["result"]["blocking_count"] == 0
        and not receipt_t1["result"]["blocking_reasons"],
        "blocking=%s"
        % (None if receipt_t1 is None else json.dumps(receipt_t1["result"]["blocking_reasons"])),
    )
    checks.add(
        "t1_findings_only_warn_or_info",
        receipt_t1 is not None and {item["severity"] for item in receipt_t1["findings"]} <= {"warn", "info"},
        "severities=%s" % (None if receipt_t1 is None else sorted({item["severity"] for item in receipt_t1["findings"]})),
    )

    # ①' 同一张 T1 回执的重验：verify 不接 baseline，只能 mismatch —— 记为已知边界。
    rc_verify_t1, verify_t1, verify_t1_path, verify_t1_block = _verify_once(
        delivery, noisy_path, noise_manifest_path, profile_t1_path, receipt_t1_path, root / "t1-baseline" / "verify"
    )
    cases["t1_baseline"]["verify"] = _verify_block(rc_verify_t1, verify_t1, verify_t1_path, "", root)
    checks.add(
        "t1_baseline_verify_recompute_accepted",
        verify_t1 is not None and verify_t1["recompute"]["status"] == "accepted",
        "recompute.status=%s" % (None if verify_t1 is None else verify_t1["recompute"]["status"]),
    )
    checks.add(
        "t1_baseline_verify_is_documented_mismatch",
        verify_t1 is not None
        and verify_t1["comparison"]["status"] == "mismatch"
        and verify_t1["comparison"]["mismatch_count"] > 0
        and verify_t1["recompute"]["finding_counts"]["warn"] == 0
        and receipt_t1 is not None
        and receipt_t1["result"]["warn_count"] > 0,
        "verify=%s mismatch=%s recompute_warn=%s receipt_warn=%s（%s）"
        % (
            None if verify_t1 is None else verify_t1["comparison"]["status"],
            None if verify_t1 is None else verify_t1["comparison"]["mismatch_count"],
            None if verify_t1 is None else verify_t1["recompute"]["finding_counts"]["warn"],
            None if receipt_t1 is None else receipt_t1["result"]["warn_count"],
            BASELINE_VERIFY_BOUNDARY,
        ),
    )

    # ② 同一噪声，budget 为空：必须 rejected + drift-unbudgeted（允许差由政策决定）。
    rc_empty, receipt_empty, _, cases["empty_baseline"] = accept_case(
        "empty-baseline", profile_empty_path, original
    )
    unbudgeted_empty = (
        [item for item in receipt_empty["findings"] if item["rule_id"] == "drift-unbudgeted"] if receipt_empty else []
    )
    checks.add(
        "empty_budget_rejected",
        receipt_empty is not None and receipt_empty["status"] == "rejected" and rc_empty == EXIT_FAIL,
        "status=%s rc=%d" % (None if receipt_empty is None else receipt_empty["status"], rc_empty),
    )
    checks.add(
        "empty_budget_unbudgeted_t1",
        len(unbudgeted_empty) == 1
        and unbudgeted_empty[0]["severity"] == "error"
        and unbudgeted_empty[0]["evidence"]["unbudgeted"] == ["T1"]
        and unbudgeted_empty[0]["evidence"]["budget"] == [],
        "drift-unbudgeted=%s"
        % json.dumps([item["evidence"] for item in unbudgeted_empty], ensure_ascii=False, sort_keys=True),
    )
    checks.add(
        "empty_budget_blocking",
        receipt_empty is not None
        and "error_finding" in receipt_empty["result"]["blocking_reasons"]
        and receipt_empty["result"]["blocking_count"] >= 1,
        "blocking=%s"
        % (None if receipt_empty is None else json.dumps(receipt_empty["result"]["blocking_reasons"])),
    )

    # ③ 对照：不传 baseline 时同一噪声副本仍 accepted 且回执可复验（manifest 已被重读为自洽）。
    rc_self, receipt_self, receipt_self_path, cases["t1_self"] = accept_case(
        "t1-self", profile_t1_path, None
    )
    self_t1 = [item for item in receipt_self["findings"] if item["rule_id"] == "drift-t1"] if receipt_self else []
    checks.add(
        "self_accepted",
        receipt_self is not None and receipt_self["status"] == "accepted" and rc_self == EXIT_OK,
        "status=%s rc=%d" % (None if receipt_self is None else receipt_self["status"], rc_self),
    )
    checks.add(
        "self_no_t1_without_baseline",
        not self_t1,
        "无 --baseline 时 manifest 事实=重读事实，drift-t1=%d（T1 归因必须靠 baseline）" % len(self_t1),
    )
    rc_verify_self, verify_self, verify_self_path, _ = _verify_once(
        delivery, noisy_path, noise_manifest_path, profile_t1_path, receipt_self_path, root / "t1-self" / "verify"
    )
    cases["t1_self"]["verify"] = _verify_block(rc_verify_self, verify_self, verify_self_path, "", root)
    checks.add(
        "self_verify_match",
        verify_self is not None
        and verify_self["comparison"]["status"] == "match"
        and verify_self["comparison"]["mismatch_count"] == 0
        and rc_verify_self == EXIT_OK
        and verify_self["recompute"]["status"] == "accepted",
        "verify=%s rc=%d"
        % (None if verify_self is None else verify_self["comparison"]["status"], rc_verify_self),
    )

    summary = {
        "schema": NOISE_SCHEMA,
        "delivery_id": delivery,
        "os_label": args.os_label,
        "inputs": facts,
        "noise": {
            "mtime_shift_hours": NOISE_SHIFT_HOURS,
            "artifact": dict(
                _artifact_facts(noisy_path, root),
                original_sha256=facts["wheel"]["sha256"],
                entries_total=content["entries_total"],
                content_changed=content["content_changed"],
                record_bytes_equal=content["record_bytes_equal"],
            ),
            "inspect": {
                "rc": rc_inspect,
                "stderr": inspect_stderr,
                "manifest": {
                    "file": _posix(noise_manifest_path, root),
                    "sha256": _file_sha256(noise_manifest_path),
                    "coverage_status": noise_manifest["coverage"]["status"],
                },
            },
            "profiles": {
                "t1": {
                    "file": _posix(profile_t1_path, root),
                    "sha256": _file_sha256(profile_t1_path),
                    "budget": profile_t1["allowances"]["budget"],
                    "metadata_facts": profile_t1["allowances"]["metadata_facts"],
                },
                "empty": {
                    "file": _posix(profile_empty_path, root),
                    "sha256": _file_sha256(profile_empty_path),
                    "budget": profile_empty["allowances"]["budget"],
                    "metadata_facts": profile_empty["allowances"]["metadata_facts"],
                },
            },
        },
        "cases": cases,
        "checks": checks.items,
        "boundaries": {"baseline_receipt_verify": BASELINE_VERIFY_BOUNDARY},
        "ok": checks.ok,
    }
    digest = _write_json(root / "summary.json", summary)

    print("noise    :: %s / %s" % (args.os_label, delivery))
    print("artifact :: %s %d B sha=%s -> %s" % (noisy_path.name, noisy_path.stat().st_size,
                                                 facts["wheel"]["sha256"][:12], noisy_sha[:12]))
    print("content  :: changed=%d/%d record_equal=%s" % (len(content["content_changed"]), content["entries_total"],
                                                          content["record_bytes_equal"]))
    for name in ("t1_baseline", "empty_baseline", "t1_self"):
        block = cases[name]
        status = "<no receipt>" if "receipt" not in block else block["receipt"]["status"]
        print("case     :: %-15s rc=%-2d status=%s findings=%s"
              % (name, block["rc"], status, json.dumps(block.get("findings_by_rule", {}), ensure_ascii=False)))
    for name in ("t1_baseline", "t1_self"):
        block = cases[name].get("verify")
        if block and "verify" in block:
            print("verify   :: %-15s comparison=%s recompute=%s rc=%d"
                  % (name, block["verify"]["comparison"], block["verify"]["recompute_status"], block["rc"]))
    for item in checks.items:
        print("check    :: %-38s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
    print("summary  :: sha256=%s" % digest)
    if not checks.ok:
        raise AssertionFailed("；".join(item["detail"] for item in checks.failed))
    return EXIT_OK


# ── diff：真实差异不漏 ────────────────────────────────────────────────────
def cmd_diff(args) -> int:
    bundle = _discover_bundle(args.bundle)
    facts = _bundle_facts(bundle)
    delivery = facts["delivery_id"]
    out = Path(args.out)
    root = out / "diff"
    root.mkdir(parents=True, exist_ok=True)

    profile = _read_json(bundle["profile_path"], "profile")
    required_paths = [row["path"] for row in profile["scope"]["required_entries"]]
    entry = args.entry or REQUIRED_ENTRIES[0][0]
    if entry not in required_paths:
        raise UsageError("--entry 必须是 profile 的必需条目：%s（当前 %s）" % (entry, ", ".join(required_paths)))

    original = bundle["wheel"]
    tampered_path = root / "work" / original.name
    tamper = _tamper_entry(original, tampered_path, entry)
    source_label = bundle["manifest"]["derived_from"]["source"]
    build_command = bundle["manifest"]["derived_from"]["build_command"]
    rc_inspect, manifest, manifest_path, inspect_stderr = _inspect_once(
        delivery, tampered_path, root / "inspect", source_label, build_command
    )

    checks = _Checks()
    checks.add(
        "tamper_one_byte",
        tamper["old_size"] == tamper["new_size"] and tamper["old_sha256"] != tamper["new_sha256"],
        "size %d -> %d，sha %s -> %s"
        % (tamper["old_size"], tamper["new_size"], tamper["old_sha256"][:12], tamper["new_sha256"][:12]),
    )
    checks.add(
        "tamper_only_target_and_record",
        tamper["changed_paths"] == sorted([entry, tamper["record"]]),
        "内容变化条目=%s（期望 = 目标 + RECORD）" % json.dumps(tamper["changed_paths"], ensure_ascii=False),
    )
    checks.add(
        "tampered_artifact_bytes_differ",
        _file_sha256(tampered_path) != facts["wheel"]["sha256"],
        "整件 sha256 变化",
    )
    checks.add(
        "tampered_inspect_complete",
        rc_inspect == EXIT_OK
        and manifest is not None
        and manifest["coverage"]["status"] == "complete"
        and manifest["format_facts"]["wheel.record_verified"] is True,
        "pack inspect rc=%d coverage=%s" % (rc_inspect, None if manifest is None else manifest["coverage"]["status"]),
    )

    cases = {}
    if manifest is None:
        checks.add("tampered_manifest_published", False, "改坏件没有产出合法 manifest：%s" % inspect_stderr)
        summary = {
            "schema": DIFF_SCHEMA,
            "delivery_id": delivery,
            "os_label": args.os_label,
            "inputs": facts,
            "tamper": tamper,
            "cases": cases,
            "checks": checks.items,
            "ok": False,
        }
        digest = _write_json(root / "summary.json", summary)
        print("diff     :: %s" % delivery)
        for item in checks.items:
            print("check    :: %-38s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
        print("summary  :: sha256=%s" % digest)
        raise AssertionFailed("；".join(item["detail"] for item in checks.failed))

    # ① 原 profile（必需条目原 hash）+ 无 baseline：必须 rejected，并定位到该 path。
    accept_dir = root / "accept"
    rc_accept, receipt, receipt_path, accept_stderr = _accept_once(
        delivery, tampered_path, manifest_path, bundle["profile_path"], accept_dir
    )
    cmd_accept = _display(
        [
            "byteproof pack accept --artifact", _input_label(tampered_path, out, bundle["dir"]),
            "--manifest", _input_label(manifest_path, out, bundle["dir"]),
            "--profile", _input_label(bundle["profile_path"], out, bundle["dir"]),
            "--out", _input_label(accept_dir, out, bundle["dir"]),
        ]
    )
    cases["no_baseline"] = _case_block(rc_accept, receipt, receipt_path, accept_stderr, root)
    cases["no_baseline"]["cmd"] = cmd_accept

    row = None
    if receipt is not None:
        rows = {item["path"]: item for item in receipt["coverage"]["required_entries"]}
        row = rows.get(entry)
        mismatch_rows = [
            item for item in receipt["coverage"]["required_entries"] if item["status"] == "hash_mismatch"
        ]
        locating = [
            item
            for item in receipt["findings"]
            if item["rule_id"] == "required-entry-hash-mismatch" and item["location"].get("path") == entry
        ]
        t12 = [item for item in receipt["findings"] if item["rule_id"] == "drift-t12"]
    checks.add(
        "diff_rejected",
        receipt is not None and receipt["status"] == "rejected" and rc_accept == EXIT_FAIL,
        "status=%s rc=%d" % (None if receipt is None else receipt["status"], rc_accept),
    )
    checks.add(
        "diff_located_to_required_entry",
        row is not None
        and row["status"] == "hash_mismatch"
        and row["expected_sha256"] == profile["scope"]["required_entries"][required_paths.index(entry)]["sha256"]
        and row["observed_sha256"] == tamper["new_sha256"],
        "coverage row=%s" % json.dumps(row, ensure_ascii=False),
    )
    checks.add(
        "diff_only_one_required_row_mismatched",
        receipt is not None and len(mismatch_rows) == 1,
        "hash_mismatch 行数=%d（期望 1）"
        % (0 if receipt is None else len(mismatch_rows)),
    )
    checks.add(
        "diff_finding_has_path_entry_field",
        len(locating) == 1
        and locating[0]["severity"] == "error"
        and locating[0]["blocking"] is True
        and locating[0]["location"].get("path") == entry
        and locating[0]["location"].get("field") == "sha256"
        and bool(locating[0]["location"].get("entry_id")),
        "locating finding=%s" % json.dumps(locating, ensure_ascii=False),
    )
    checks.add(
        "diff_blocking_reason",
        receipt is not None and "required_entry_hash_mismatch" in receipt["result"]["blocking_reasons"],
        "blocking=%s" % (None if receipt is None else json.dumps(receipt["result"]["blocking_reasons"])),
    )
    checks.add(
        "diff_no_t12_without_baseline",
        not t12,
        "无 --baseline 时 manifest 由改坏件重读而来，organ 只报 drift-cause（T12=%d；T12 归因在 baseline 变体）"
        % (0 if receipt is None else len(t12)),
    )

    # ② rejected 回执的重验：comparison=match + rc0，但 recompute 仍是 rejected。
    rc_verify, verify, verify_path, verify_stderr = _verify_once(
        delivery, tampered_path, manifest_path, bundle["profile_path"], receipt_path, root / "verify"
    )
    cases["no_baseline"]["verify"] = _verify_block(rc_verify, verify, verify_path, verify_stderr, root)
    checks.add(
        "diff_verify_match",
        verify is not None
        and verify["comparison"]["status"] == "match"
        and verify["comparison"]["mismatch_count"] == 0
        and rc_verify == EXIT_OK,
        "verify=%s mismatch=%s rc=%d"
        % (
            None if verify is None else verify["comparison"]["status"],
            None if verify is None else verify["comparison"]["mismatch_count"],
            rc_verify,
        ),
    )
    checks.add(
        "diff_verify_recompute_rejected",
        verify is not None
        and verify["recompute"]["status"] == "rejected"
        and verify["receipt_ref"]["status"] == "rejected"
        and verify["comparison"]["first_divergence"] is None,
        "recompute=%s receipt_ref=%s first_divergence=%s"
        % (
            None if verify is None else verify["recompute"]["status"],
            None if verify is None else verify["receipt_ref"]["status"],
            None if verify is None else json.dumps(verify["comparison"]["first_divergence"]),
        ),
    )
    checks.add(
        "diff_verify_is_not_accepted",
        verify is not None
        and not (verify["comparison"]["status"] == "match" and verify["recompute"]["status"] == "accepted"),
        "match 只表示被核回执被准确复现；本例 recompute=%s"
        % (None if verify is None else verify["recompute"]["status"]),
    )

    # ③ 补充证据（accept 级）：带 --baseline 原 wheel 时 organ 把差异归因成 T12 并定位 path/field。
    baseline_dir = root / "accept-baseline"
    rc_bl, receipt_bl, receipt_bl_path, stderr_bl = _accept_once(
        delivery, tampered_path, manifest_path, bundle["profile_path"], baseline_dir, baseline=original
    )
    cases["baseline"] = _case_block(rc_bl, receipt_bl, receipt_bl_path, stderr_bl, root)
    cases["baseline"]["cmd"] = _display(
        [
            "byteproof pack accept --artifact", _input_label(tampered_path, out, bundle["dir"]),
            "--manifest", _input_label(manifest_path, out, bundle["dir"]),
            "--profile", _input_label(bundle["profile_path"], out, bundle["dir"]),
            "--baseline", _input_label(original, out, bundle["dir"]),
            "--out", _input_label(baseline_dir, out, bundle["dir"]),
        ]
    )
    t12_bl = [item for item in receipt_bl["findings"] if item["rule_id"] == "drift-t12"] if receipt_bl else []
    at_entry = [item for item in t12_bl if item["location"].get("path") == entry]
    checks.add(
        "baseline_t12_localizes_entry",
        receipt_bl is not None
        and receipt_bl["status"] == "rejected"
        and rc_bl == EXIT_FAIL
        and len(at_entry) == 1
        and at_entry[0]["severity"] == "error"
        and at_entry[0]["location"].get("field") == "content"
        and bool(at_entry[0]["location"].get("entry_id")),
        "drift-t12@%s=%s" % (entry, json.dumps(at_entry, ensure_ascii=False)),
    )
    checks.add(
        "baseline_verify_boundary",
        True,
        BASELINE_VERIFY_BOUNDARY + "（本变体只做 accept 级定位证据，不冒充 verify match）",
    )

    summary = {
        "schema": DIFF_SCHEMA,
        "delivery_id": delivery,
        "os_label": args.os_label,
        "inputs": facts,
        "tamper": dict(
            tamper,
            artifact=_artifact_facts(tampered_path, root),
            manifest={
                "file": _posix(manifest_path, root),
                "sha256": _file_sha256(manifest_path),
                "coverage_status": manifest["coverage"]["status"],
            },
        ),
        "cases": cases,
        "checks": checks.items,
        "boundaries": {"baseline_receipt_verify": BASELINE_VERIFY_BOUNDARY},
        "ok": checks.ok,
    }
    digest = _write_json(root / "summary.json", summary)

    print("diff     :: %s / %s" % (args.os_label, delivery))
    print("tamper   :: %s %d->%d B sha=%s->%s" % (entry, tamper["old_size"], tamper["new_size"],
                                                   tamper["old_sha256"][:12], tamper["new_sha256"][:12]))
    print("accept   :: status=%s rc=%d blocking=%s"
          % (None if receipt is None else receipt["status"], rc_accept,
             None if receipt is None else json.dumps(receipt["result"]["blocking_reasons"])))
    print("verify   :: comparison=%s recompute=%s rc=%d"
          % (None if verify is None else verify["comparison"]["status"],
             None if verify is None else verify["recompute"]["status"], rc_verify))
    print("baseline :: status=%s rc=%d t12@entry=%d"
          % (None if receipt_bl is None else receipt_bl["status"], rc_bl, len(at_entry)))
    for item in checks.items:
        print("check    :: %-38s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
    print("summary  :: sha256=%s" % digest)
    if not checks.ok:
        raise AssertionFailed("；".join(item["detail"] for item in checks.failed))
    return EXIT_OK


# ── gaps：读取器失败 / 覆盖缺口 ────────────────────────────────────────────
def cmd_gaps(args) -> int:
    bundle = _discover_bundle(args.bundle)
    facts = _bundle_facts(bundle)
    delivery = facts["delivery_id"]
    out = Path(args.out)
    root = out / "gaps"
    root.mkdir(parents=True, exist_ok=True)
    work = root / "work"
    original = bundle["wheel"]
    profile = _read_json(bundle["profile_path"], "profile")
    checks = _Checks()
    cases = {}

    # ① 截断容器：连 EOCD 一起切掉 -> 输入不合法（rc2），不得产出 manifest/回执。
    truncated = _truncate_copy(original, work / "truncated.whl")
    rc_t, manifest_t, manifest_t_path, stderr_t = _inspect_once(
        delivery, truncated, root / "inspect-truncated"
    )
    cases["truncated"] = {
        "cmd": _display(
            ["byteproof pack inspect --artifact", _posix(truncated, out),
             "--delivery-id", delivery, "--out", _posix(root / "inspect-truncated", out)]
        ),
        "rc": rc_t,
        "state": "input_invalid" if rc_t == EXIT_USAGE else "unexpected",
        "message": stderr_t,
        "manifest_published": manifest_t_path.exists(),
    }
    checks.add(
        "truncated_is_input_invalid",
        rc_t == EXIT_USAGE and manifest_t is None and not manifest_t_path.exists(),
        "rc=%d manifest=%s" % (rc_t, manifest_t_path.exists()),
    )
    checks.add(
        "truncated_reader_gap_located",
        "不是可读" in stderr_t,
        "message=%s" % stderr_t,
    )

    # ② 损坏成员：中央目录完好、条目数据坏了 -> manifest incomplete + 回执 incomplete。
    corrupted_path = work / "corrupted.whl"
    corrupt_info = _corrupt_member(original, corrupted_path)
    rc_c, manifest_c, manifest_c_path, stderr_c = _inspect_once(
        delivery, corrupted_path, root / "inspect-corrupted"
    )
    cases["corrupted"] = {
        "cmd": _display(
            ["byteproof pack inspect --artifact", _posix(corrupted_path, out),
             "--delivery-id", delivery, "--out", _posix(root / "inspect-corrupted", out)]
        ),
        "rc": rc_c,
        "state": "incomplete" if manifest_c is not None and manifest_c["coverage"]["status"] == "incomplete" else "unexpected",
        "message": stderr_c,
        "entry": corrupt_info["entry"],
        "byte_position": corrupt_info["byte_position"],
        "manifest": None
        if manifest_c is None
        else {
            "file": _posix(manifest_c_path, out),
            "sha256": _file_sha256(manifest_c_path),
            "coverage_status": manifest_c["coverage"]["status"],
            "unread_regions": manifest_c["coverage"]["unread_regions"],
        },
    }
    checks.add(
        "corrupted_is_incomplete",
        rc_c == EXIT_FAIL
        and manifest_c is not None
        and manifest_c["coverage"]["status"] == "incomplete"
        and manifest_c_path.exists(),
        "rc=%d coverage=%s" % (rc_c, None if manifest_c is None else manifest_c["coverage"]["status"]),
    )
    checks.add(
        "corrupted_unread_region_registered",
        manifest_c is not None
        and any(region["kind"] == "read_error" for region in manifest_c["coverage"]["unread_regions"]),
        "unread=%s" % json.dumps(None if manifest_c is None else manifest_c["coverage"]["unread_regions"], ensure_ascii=False),
    )
    if manifest_c is not None:
        accept_dir = root / "accept-corrupted"
        rc_ca, receipt_ca, receipt_ca_path, stderr_ca = _accept_once(
            delivery, corrupted_path, manifest_c_path, bundle["profile_path"], accept_dir
        )
        cases["corrupted"]["accept"] = _case_block(rc_ca, receipt_ca, receipt_ca_path, stderr_ca, root)
        cases["corrupted"]["accept"]["cmd"] = _display(
            ["byteproof pack accept --artifact", _input_label(corrupted_path, out, bundle["dir"]),
             "--manifest", _input_label(manifest_c_path, out, bundle["dir"]),
             "--profile", _input_label(bundle["profile_path"], out, bundle["dir"]),
             "--out", _input_label(accept_dir, out, bundle["dir"])]
        )
        checks.add(
            "corrupted_accept_incomplete",
            receipt_ca is not None and receipt_ca["status"] == "incomplete" and rc_ca == EXIT_FAIL,
            "status=%s rc=%d" % (None if receipt_ca is None else receipt_ca["status"], rc_ca),
        )
        checks.add(
            "corrupted_accept_reasons_located",
            receipt_ca is not None
            and {"manifest_incomplete", "unsupported_region"} <= set(receipt_ca["result"]["incomplete_reasons"]),
            "incomplete_reasons=%s"
            % (None if receipt_ca is None else json.dumps(receipt_ca["result"]["incomplete_reasons"])),
        )
        checks.add(
            "corrupted_accept_not_accepted",
            receipt_ca is not None and receipt_ca["status"] != "accepted",
            "status=%s" % (None if receipt_ca is None else receipt_ca["status"]),
        )
    else:
        checks.add("corrupted_accept_incomplete", False, "损坏件没有 manifest，无法进入 accept")
        checks.add("corrupted_accept_reasons_located", False, "损坏件没有 manifest，无法进入 accept")
        checks.add("corrupted_accept_not_accepted", False, "损坏件没有 manifest，无法进入 accept")

    # ③ tar / tar.gz：读取器只有 wheel/zip（R2.1b §7.3 同口径：rc2，不是假装 incomplete）。
    tar_path = work / "artifact-gap.tar"
    gz_path = work / "artifact-gap.tar.gz"
    tar_entries = _write_tar_pair(original, tar_path, gz_path)
    for label, artifact in (("tar", tar_path), ("tar.gz", gz_path)):
        rc_x, manifest_x, manifest_x_path, stderr_x = _inspect_once(
            delivery, artifact, root / ("inspect-" + label)
        )
        cases[label] = {
            "cmd": _display(
                ["byteproof pack inspect --artifact", _posix(artifact, out),
                 "--delivery-id", delivery, "--out", _posix(root / ("inspect-" + label), out)]
            ),
            "rc": rc_x,
            "state": "input_invalid" if rc_x == EXIT_USAGE else "unexpected",
            "message": stderr_x,
            "manifest_published": manifest_x_path.exists(),
        }
        checks.add(
            "%s_inspect_reader_missing_is_input_invalid" % label,
            rc_x == EXIT_USAGE and manifest_x is None and not manifest_x_path.exists(),
            "rc=%d manifest=%s" % (rc_x, manifest_x_path.exists()),
        )
        checks.add(
            "%s_reader_gap_located" % label,
            "只支持 wheel/zip" in stderr_x,
            "message=%s" % stderr_x,
        )
        accept_dir = root / ("accept-" + label)
        rc_xa, receipt_xa, receipt_xa_path, stderr_xa = _accept_once(
            delivery, artifact, bundle["manifest_path"], bundle["profile_path"], accept_dir
        )
        cases[label]["accept"] = _case_block(rc_xa, receipt_xa, receipt_xa_path, stderr_xa, root)
        cases[label]["accept"]["cmd"] = _display(
            ["byteproof pack accept --artifact", _input_label(artifact, out, bundle["dir"]),
             "--manifest", _input_label(bundle["manifest_path"], out, bundle["dir"]),
             "--profile", _input_label(bundle["profile_path"], out, bundle["dir"]),
             "--out", _input_label(accept_dir, out, bundle["dir"])]
        )
        cases[label]["accept"]["state"] = "contract_breach" if rc_xa == EXIT_CONTRACT else "unexpected"
        checks.add(
            "%s_accept_not_accepted" % label,
            rc_xa in (EXIT_FAIL, EXIT_CONTRACT) and not receipt_xa_path.exists(),
            "rc=%d（工件与 wheel manifest 不是同一份字节：identity 违约；不是 accepted，也没有回执）" % rc_xa,
        )

    # ④ profile 要求未接通的核心器官 -> incomplete + missing_reader（不得 accepted）。
    gap_auditor = _profile_variant(profile, required_auditors=[GAP_AUDITOR_ROW])
    gap_auditor_path = root / "profiles" / "missing-auditor" / ("%s.profile.json" % delivery)
    _write_json(gap_auditor_path, gap_auditor)
    auditor_dir = root / "accept-missing-auditor"
    rc_ma, receipt_ma, receipt_ma_path, stderr_ma = _accept_once(
        delivery, original, bundle["manifest_path"], gap_auditor_path, auditor_dir
    )
    cases["missing_auditor"] = _case_block(rc_ma, receipt_ma, receipt_ma_path, stderr_ma, root)
    cases["missing_auditor"]["cmd"] = _display(
        ["byteproof pack accept --artifact", _input_label(original, out, bundle["dir"]),
         "--manifest", _input_label(bundle["manifest_path"], out, bundle["dir"]),
         "--profile", _input_label(gap_auditor_path, out, bundle["dir"]),
         "--out", _input_label(auditor_dir, out, bundle["dir"])]
    )
    auditor_rows = {} if receipt_ma is None else {row["organ"]: row for row in receipt_ma["coverage"]["auditors"]}
    gap_row = auditor_rows.get(GAP_ORGAN)
    checks.add(
        "missing_auditor_is_incomplete",
        receipt_ma is not None and receipt_ma["status"] == "incomplete" and rc_ma == EXIT_FAIL,
        "status=%s rc=%d" % (None if receipt_ma is None else receipt_ma["status"], rc_ma),
    )
    checks.add(
        "missing_auditor_status_missing_reader",
        gap_row is not None and gap_row["status"] == "missing_reader" and gap_row["required"] is True,
        "auditor row=%s" % json.dumps(gap_row, ensure_ascii=False),
    )
    checks.add(
        "missing_auditor_reason_located",
        receipt_ma is not None
        and "required_auditor_missing_reader" in receipt_ma["result"]["incomplete_reasons"],
        "incomplete_reasons=%s"
        % (None if receipt_ma is None else json.dumps(receipt_ma["result"]["incomplete_reasons"])),
    )

    # ⑤ profile 要求一个工件里没有的必需条目 -> rejected + missing path（定位缺失条目）。
    gap_entry = _profile_variant(profile, extra_entries=[GAP_ENTRY_ROW])
    gap_entry_path = root / "profiles" / "missing-entry" / ("%s.profile.json" % delivery)
    _write_json(gap_entry_path, gap_entry)
    entry_dir = root / "accept-missing-entry"
    rc_me, receipt_me, receipt_me_path, stderr_me = _accept_once(
        delivery, original, bundle["manifest_path"], gap_entry_path, entry_dir
    )
    cases["missing_entry"] = _case_block(rc_me, receipt_me, receipt_me_path, stderr_me, root)
    cases["missing_entry"]["cmd"] = _display(
        ["byteproof pack accept --artifact", _input_label(original, out, bundle["dir"]),
         "--manifest", _input_label(bundle["manifest_path"], out, bundle["dir"]),
         "--profile", _input_label(gap_entry_path, out, bundle["dir"]),
         "--out", _input_label(entry_dir, out, bundle["dir"])]
    )
    missing_rows = (
        []
        if receipt_me is None
        else [row for row in receipt_me["coverage"]["required_entries"] if row["status"] == "missing"]
    )
    missing_findings = (
        []
        if receipt_me is None
        else [item for item in receipt_me["findings"] if item["rule_id"] == "required-entry-missing"]
    )
    checks.add(
        "missing_entry_rejected",
        receipt_me is not None and receipt_me["status"] == "rejected" and rc_me == EXIT_FAIL,
        "status=%s rc=%d" % (None if receipt_me is None else receipt_me["status"], rc_me),
    )
    checks.add(
        "missing_entry_located",
        len(missing_rows) == 1
        and missing_rows[0]["path"] == GAP_ENTRY
        and len(missing_findings) == 1
        and missing_findings[0]["location"].get("path") == GAP_ENTRY
        and missing_findings[0]["severity"] == "error",
        "missing row=%s finding=%s"
        % (json.dumps(missing_rows, ensure_ascii=False), json.dumps(missing_findings, ensure_ascii=False)),
    )
    checks.add(
        "missing_entry_blocking_reason",
        receipt_me is not None and "required_entry_missing" in receipt_me["result"]["blocking_reasons"],
        "blocking=%s" % (None if receipt_me is None else json.dumps(receipt_me["result"]["blocking_reasons"])),
    )

    # 任何一项 accepted 都是负控失败 —— 单独一格，避免被其它格掩盖。
    accepted_any = []
    for name, block in cases.items():
        for scope in (block, block.get("accept") or {}):
            receipt = scope.get("receipt") if isinstance(scope, dict) else None
            if receipt and receipt.get("status") == "accepted":
                accepted_any.append(name)
    checks.add(
        "no_gap_case_is_accepted",
        not accepted_any,
        "accepted 的负控：%s" % (accepted_any or "无"),
    )

    summary = {
        "schema": GAPS_SCHEMA,
        "delivery_id": delivery,
        "os_label": args.os_label,
        "inputs": facts,
        "tar": {"entries": tar_entries, "mtime": TAR_MTIME},
        "cases": cases,
        "checks": checks.items,
        "boundaries": {
            "tar_reader": (
                "读取器只有 wheel/zip：`pack inspect` 对 tar/tar.gz 是输入不合法 rc2（R2.1b §7.3 同口径），"
                "不是 incomplete。accept 侧的 `reader_missing -> incomplete` 分支需要一份该容器的 manifest，"
                "而产品没有 tar 读取器、产不出这种 manifest；本批不手写合成 manifest 冒充。"
            ),
            "missing_auditor": "profile 要求未接通器官 -> incomplete（missing_reader），不冒充已执行。",
            "missing_entry": "profile 必需条目缺失 -> rejected（required_entry_missing），定位到 path。",
        },
        "ok": checks.ok,
    }
    digest = _write_json(root / "summary.json", summary)

    print("gaps     :: %s / %s" % (args.os_label, delivery))
    for name in ("truncated", "corrupted", "tar", "tar.gz", "missing_auditor", "missing_entry"):
        block = cases[name]
        state = block.get("state") or (block.get("receipt") or {}).get("status") or "<none>"
        print("case     :: %-15s rc=%-2d state=%s" % (name, block["rc"], state))
    for item in checks.items:
        print("check    :: %-46s %s" % (item["id"], "OK" if item["ok"] else "FAIL — " + item["detail"]))
    print("summary  :: sha256=%s" % digest)
    if not checks.ok:
        raise AssertionFailed("；".join(item["detail"] for item in checks.failed))
    return EXIT_OK


# ── CLI ────────────────────────────────────────────────────────────────────
def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="r2_double_env",
        description=(
            "R2.2a/R2.2b 验收 harness：profile / accept / compare / caveat / "
            "noise / diff / gaps"
        ),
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

    noise_parser = subparsers.add_parser("noise", help="允许噪声矩阵：budget T1 accepted / budget [] rejected")
    noise_parser.add_argument("--bundle", required=True, help="bundle 目录（dist/ + artifacts/）")
    noise_parser.add_argument("--out", required=True, help="输出目录（只写 noise/）")
    noise_parser.add_argument("--os-label", default="local", help="环境标签（写进 summary）")

    diff_parser = subparsers.add_parser("diff", help="真实差异：必需条目改 1 字节 -> rejected 且可复验")
    diff_parser.add_argument("--bundle", required=True, help="bundle 目录（dist/ + artifacts/）")
    diff_parser.add_argument("--out", required=True, help="输出目录（只写 diff/）")
    diff_parser.add_argument("--entry", help="被改坏的必需条目（缺省取 harness 的第一个必需条目）")
    diff_parser.add_argument("--os-label", default="local", help="环境标签（写进 summary）")

    gaps_parser = subparsers.add_parser("gaps", help="读取器失败 / 覆盖缺口负控（任何 accepted 即失败）")
    gaps_parser.add_argument("--bundle", required=True, help="bundle 目录（dist/ + artifacts/）")
    gaps_parser.add_argument("--out", required=True, help="输出目录（只写 gaps/）")
    gaps_parser.add_argument("--os-label", default="local", help="环境标签（写进 summary）")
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
        "noise": cmd_noise,
        "diff": cmd_diff,
        "gaps": cmd_gaps,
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
