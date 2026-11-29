"""byteproof 唯一入口：``byteproof <subcommand> ...``。

子命令三组（器官不得自带 CLI，新增能力一律作为 auditor 注册）：

    byteproof list [--json]
    byteproof check <slug> --input <file|-> [--basis <file>] [--json]
    byteproof pack inspect|accept ...      # R2.1a 单包验收
    byteproof receipt verify ...           # R2.1b 第二侧重读重跑 + 第一处分歧
    （契约见 docs/r2-byteproof-contract.md）

退出码见 :mod:`byteproof.core.ledger`：0 无阻断 / 1 有阻断 / 2 输入不合法 / 3 契约违约。
``pack`` 与 ``receipt`` 沿用同一组 0/1/2/3，但语义按 R2 契约聚合：0 验收通过 /
1 rejected 或 incomplete 或 verify mismatch / 2 输入非法 / 3 契约违约。

**规则包从哪来**：``--basis`` 给了就用它；没给就找随包分发的
``byteproof/data/<slug>.basis.json``（器官自己的规则包）；两者都没有才是空规则包
（此时器官调 ``basis.ref`` 会抛 ``RuleMissing`` -> 退出码 3）。
这条解析放在 CLI 而不是器官里：器官不读文件是契约，而 SKELETON-SPEC §2 把
``<product> check <slug> --input <file>`` 定成唯一的调用形态 —— 它没有 ``--basis``，
所以"不带参数也该能审"必须由宿主保证。
"""

from __future__ import annotations

import argparse
import json
import os
import sys

from byteproof import __version__
from byteproof.auditors import load_builtin
from byteproof.core.basis import Basis, RuleMissing
from byteproof.core.ledger import EXIT_CONTRACT, EXIT_INPUT, EXIT_OK, ContractError, Report
from byteproof.core.registry import PackMissing, all_packs, get
from byteproof.pack.accept import accept_and_write, inspect_artifact
from byteproof.pack.contract import ContractBreach
from byteproof.pack.verify import verify_artifact

PRODUCT = "byteproof"

#: 随包规则包的目录（相对本模块）。
DATA_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")


def shipped_basis_path(slug: str):
    """器官的随包规则包路径；没有就返回 ``None``（不是错误，只是"该器官没带规则"）。"""
    path = os.path.join(DATA_DIR, "%s.basis.json" % slug)
    return path if os.path.isfile(path) else None


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="byteproof",
        description="字节层缺陷取证引擎：给定工件与规则包，输出可复算的缺陷账本",
    )
    parser.add_argument("--version", action="version", version="%s %s" % (PRODUCT, __version__))
    subparsers = parser.add_subparsers(dest="command")

    list_parser = subparsers.add_parser("list", help="列出已注册的器官")
    list_parser.add_argument("--json", action="store_true", help="机器可读输出")

    check_parser = subparsers.add_parser("check", help="用某个器官做一次审计")
    check_parser.add_argument("slug", help="器官 slug")
    check_parser.add_argument("--input", required=True, help="输入 JSON 路径；- 表示 stdin")
    check_parser.add_argument("--basis", help="规则包 JSON 路径（缺省=空规则包）")
    check_parser.add_argument("--json", action="store_true", help="机器可读输出")

    pack_parser = subparsers.add_parser("pack", help="R2 工件验收：pack inspect / pack accept")
    pack_sub = pack_parser.add_subparsers(dest="pack_command", metavar="{inspect,accept}")

    inspect_parser = pack_sub.add_parser("inspect", help="只读装载真实工件，生成 artifact-manifest")
    inspect_parser.add_argument("--artifact", required=True, help="真实工件路径（本批支持 .whl / .zip）")
    inspect_parser.add_argument("--delivery-id", required=True, help="交付逻辑 ID（同时是落盘文件名基名）")
    inspect_parser.add_argument("--out", required=True, help="输出目录（只写 <id>.manifest.json 与 .staging/）")
    inspect_parser.add_argument("--source-label", help="来源标签（提交号/仓内相对身份）；不得写本机绝对路径")
    inspect_parser.add_argument("--build-command", help="构建命令标签；缺省记 <not-recorded>")
    inspect_parser.add_argument("--json", action="store_true", help="机器可读输出（artifact-manifest）")

    accept_parser = pack_sub.add_parser("accept", help="按 profile 验收真实工件，生成 acceptance-receipt")
    accept_parser.add_argument("--artifact", required=True, help="真实工件路径（本批支持 .whl / .zip）")
    accept_parser.add_argument("--manifest", required=True, help="artifact-manifest JSON 路径")
    accept_parser.add_argument("--profile", required=True, help="acceptance-profile JSON 路径")
    accept_parser.add_argument("--out", required=True, help="输出目录（只写 <id>.receipt.json 与 .staging/）")
    accept_parser.add_argument("--baseline", help="可选基线工件：传了才做两份真实工件之间的差异归因")
    accept_parser.add_argument(
        "--party",
        choices=("sender", "receiver"),
        default="sender",
        help="本回执由哪一侧生成（默认 sender）",
    )
    accept_parser.add_argument("--json", action="store_true", help="机器可读输出（acceptance-receipt）")

    receipt_parser = subparsers.add_parser("receipt", help="R2 回执重验：receipt verify（第二侧重读重跑）")
    receipt_sub = receipt_parser.add_subparsers(dest="receipt_command", metavar="{verify}")

    verify_parser = receipt_sub.add_parser(
        "verify", help="重读真实工件并重跑 profile 必需器官，对照被核回执，输出第一处分歧"
    )
    verify_parser.add_argument("--artifact", required=True, help="真实工件路径（与 pack accept 同一份字节）")
    verify_parser.add_argument("--manifest", required=True, help="artifact-manifest JSON 路径（被核声明的来源标签）")
    verify_parser.add_argument("--profile", required=True, help="acceptance-profile JSON 路径（验收政策）")
    verify_parser.add_argument("--receipt", required=True, help="被核 acceptance-receipt JSON 路径（只当对照对象）")
    verify_parser.add_argument("--out", required=True, help="输出目录（只写 <id>.verify.json 与 .staging/）")
    verify_parser.add_argument(
        "--party-id", default="verifier", help="重验方身份（1–80 字符，默认 verifier；写进 verifier.party_id）"
    )
    verify_parser.add_argument("--json", action="store_true", help="机器可读输出（receipt-verify）")
    return parser


def main(argv=None) -> int:
    load_builtin()
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command is None:
        parser.print_help()
        return EXIT_OK
    try:
        if args.command == "list":
            return _cmd_list(args)
        if args.command == "check":
            return _cmd_check(args)
        if args.command == "pack":
            return _cmd_pack(args)
        if args.command == "receipt":
            return _cmd_receipt(args)
    except (ContractError, ContractBreach, PackMissing, RuleMissing) as exc:
        # 契约违约：无依据下 error、规则包版本缺失、规则/器官不存在、R2 对象自相矛盾
        print("%s: %s" % (type(exc).__name__, exc), file=sys.stderr)
        return EXIT_CONTRACT
    except (OSError, ValueError) as exc:
        # 输入不合法：文件缺失、JSON 解析失败、必填字段缺、工件不可读
        print("输入不合法：%s" % exc, file=sys.stderr)
        return EXIT_INPUT
    return EXIT_INPUT


def _cmd_list(args) -> int:
    packs = all_packs()
    if args.json:
        print(json.dumps([pack.as_dict() for pack in packs], ensure_ascii=False, indent=2))
        return EXIT_OK
    if not packs:
        print("（未注册任何器官）")
        return EXIT_OK
    for pack in packs:
        print("%-28s %-10s %s" % (pack.slug, pack.version, pack.summary))
    return EXIT_OK


def _cmd_check(args) -> int:
    pack = get(args.slug)
    subject = _load_subject(args.input)
    missing = [name for name in pack.input_fields if name not in subject]
    if missing:
        raise ValueError("输入缺少必填字段：%s" % ", ".join(missing))
    basis = _load_basis(args.basis, pack.slug)

    report = Report(
        product=PRODUCT,
        organ=pack.slug,
        organ_version=pack.version,
        subject=_subject_label(args.input),
        records=tuple(pack.evaluate(subject, basis)),
    )
    if args.json:
        print(json.dumps(report.as_dict(), ensure_ascii=False, indent=2))
    else:
        for line in report.as_lines():
            print(line)
    return report.exit_code()


def _cmd_pack(args) -> int:
    if args.pack_command == "inspect":
        return _cmd_pack_inspect(args)
    if args.pack_command == "accept":
        return _cmd_pack_accept(args)
    print("用法：byteproof pack {inspect,accept} ...", file=sys.stderr)
    return EXIT_INPUT


def _cmd_pack_inspect(args) -> int:
    manifest, final, exit_code = inspect_artifact(
        args.artifact,
        args.delivery_id,
        args.out,
        source_label=args.source_label,
        build_command=args.build_command,
    )
    if args.json:
        print(json.dumps(manifest, ensure_ascii=False, indent=2))
        return exit_code
    coverage = manifest["coverage"]
    record = manifest["format_facts"]
    print("manifest :: %s" % manifest["delivery_id"])
    print(
        "artifact  %s (%s, %d B)"
        % (manifest["artifact"]["filename"], manifest["artifact"]["format"], manifest["artifact"]["size_bytes"])
    )
    print("sha256    %s" % manifest["artifact"]["sha256"])
    print(
        "reader    %s %s (%s, %s) unchanged=%s"
        % (
            manifest["reader"]["id"],
            manifest["reader"]["version"],
            manifest["reader"]["implementation"],
            manifest["reader"]["mode"],
            str(manifest["reader"]["artifact_unchanged"]).lower(),
        )
    )
    print(
        "coverage  %s %d/%d entries, %d B"
        % (coverage["status"], coverage["entries_read"], coverage["entries_total"], coverage["uncompressed_bytes_read"])
    )
    if "wheel.record_verified" in record:
        print(
            "record    verified=%s rows=%s mismatches=%d"
            % (
                str(record["wheel.record_verified"]).lower(),
                record.get("wheel.record_rows", 0),
                len(record.get("wheel.record_mismatches") or []),
            )
        )
    print("entries   %d" % len(manifest["entries"]))
    print("out       %s" % os.path.basename(final))
    return exit_code


def _cmd_pack_accept(args) -> int:
    receipt, exit_code, digest, final = accept_and_write(
        args.artifact,
        args.manifest,
        args.profile,
        args.out,
        baseline=args.baseline,
        party=args.party,
    )
    if args.json:
        print(json.dumps(receipt, ensure_ascii=False, indent=2))
        return exit_code
    coverage = receipt["coverage"]["summary"]
    result = receipt["result"]
    print("receipt :: %s (%s)" % (receipt["delivery_id"], receipt["party"]["side"]))
    print("status  %s exit=%d" % (receipt["status"], receipt["exit_code"]))
    print("entries %d/%d checked" % (coverage["required_entry_checked"], coverage["required_entry_total"]))
    print("auditors %d/%d checked" % (coverage["required_auditor_checked"], coverage["required_auditor_total"]))
    print(
        "findings error=%d warn=%d info=%d"
        % (result["error_count"], result["warn_count"], result["info_count"])
    )
    if result["blocking_reasons"]:
        print("blocking %s" % ", ".join(result["blocking_reasons"]))
    if result["incomplete_reasons"]:
        print("incomplete %s" % ", ".join(result["incomplete_reasons"]))
    print("digest  %s" % digest)
    print("out     %s" % os.path.basename(final))
    return exit_code


def _cmd_receipt(args) -> int:
    if args.receipt_command == "verify":
        return _cmd_receipt_verify(args)
    print("用法：byteproof receipt {verify} ...", file=sys.stderr)
    return EXIT_INPUT


def _cmd_receipt_verify(args) -> int:
    verify, exit_code, final = verify_artifact(
        args.artifact,
        args.manifest,
        args.profile,
        args.receipt,
        args.out,
        party_id=args.party_id,
    )
    if args.json:
        print(json.dumps(verify, ensure_ascii=False, indent=2))
        return exit_code
    reread = verify["reread"]
    comparison = verify["comparison"]
    recompute = verify["recompute"]
    print("verify  :: %s (%s)" % (verify["delivery_id"], verify["verifier"]["party_id"]))
    print(
        "artifact %s sha=%s entries=%d/%d unchanged=%s"
        % (
            verify["artifact"]["filename"],
            verify["artifact"]["sha256"],
            reread["entries_read"],
            reread["entries_total"],
            str(reread["artifact_unchanged"]).lower(),
        )
    )
    print(
        "manifest claimed=%s recomputed=%s match=%s"
        % (
            reread["claimed_manifest_sha256"],
            reread["recomputed_manifest_sha256"],
            str(reread["manifest_match"]).lower(),
        )
    )
    print(
        "recompute %s entries=%d/%d auditors=%d/%d findings error=%d warn=%d info=%d"
        % (
            recompute["status"],
            recompute["coverage_summary"]["required_entry_checked"],
            recompute["coverage_summary"]["required_entry_total"],
            recompute["coverage_summary"]["required_auditor_checked"],
            recompute["coverage_summary"]["required_auditor_total"],
            recompute["finding_counts"]["error"],
            recompute["finding_counts"]["warn"],
            recompute["finding_counts"]["info"],
        )
    )
    print(
        "compare  %s exit=%d mismatches=%d"
        % (comparison["status"], verify["exit_code"], comparison["mismatch_count"])
    )
    first = comparison["first_divergence"]
    if first is not None:
        anchor = first.get("path") or first.get("entry_id") or ""
        print(
            "first    #%d %s %s%s"
            % (
                first["sequence"],
                first["kind"],
                first.get("field") or "",
                (" @" + anchor) if anchor else "",
            )
        )
        print("  left   %r" % (first["left_value"],))
        print("  right  %r" % (first["right_value"],))
    print("out      %s" % os.path.basename(final))
    return exit_code


def _load_basis(path, slug: str) -> Basis:
    """``--basis`` 优先，其次器官随包规则包，最后才是空规则包。"""
    if path:
        return Basis.from_json(path)
    shipped = shipped_basis_path(slug)
    if shipped is not None:
        return Basis.from_json(shipped)
    return Basis.empty()


def _load_subject(source: str) -> dict:
    if source == "-":
        data = json.load(sys.stdin)
    else:
        with open(source, "r", encoding="utf-8") as handle:
            data = json.load(handle)
    if not isinstance(data, dict):
        raise ValueError("输入必须是 JSON 对象")
    return data


def _subject_label(source: str) -> str:
    if source == "-":
        return "<stdin>"
    return os.path.basename(source)


if __name__ == "__main__":  # pragma: no cover
    sys.exit(main())