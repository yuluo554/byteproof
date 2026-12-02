"""15 个活跃器官的端到端契约：输入文件 → 账本 JSON → 断言。

每个旧器官至少一条 E2E；覆盖不降的机械证据。只断言产品契约（账本形状、依据、
计数、退出码、确定性），不复制各器官的逐规则单测。
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from byteproof.cli import main

ROOT = Path(__file__).resolve().parents[1]
SAMPLES = ROOT / "samples"

ORGANS = (
    "artifact-drift",
    "cert-ledger",
    "config-drift",
    "contract-drift",
    "depcheck-live",
    "http-semantics",
    "image-oracle",
    "media-trace",
    "media-type-check",
    "merge-fidelity",
    "mojibake-forensics",
    "sqltrace",
    "subset-audit",
    "testdeck",
    "version-audit",
)


@pytest.mark.parametrize("slug", ORGANS)
def test_organ_end_to_end(slug, tmp_path, capsys):
    source = SAMPLES / ("%s.minimal.json" % slug)
    subject = tmp_path / "input.json"
    if slug == "media-type-check":
        # 随包最小样例是 clean 路径（0 条记录）；E2E 用缺 boundary 的非平凡输入。
        subject.write_text(
            json.dumps({
                "parts": [{
                    "path": "0", "content_type": "multipart/mixed", "boundary": None,
                    "headers": [{"name": "Subject", "value": "x"}], "body": "hello",
                }]
            }),
            encoding="utf-8",
        )
    else:
        assert source.is_file(), source
        subject.write_text(source.read_text(encoding="utf-8"), encoding="utf-8")

    rc = main(["check", slug, "--input", str(subject), "--json"])
    first = capsys.readouterr().out
    assert rc in (0, 1), (slug, rc)
    report = json.loads(first)

    assert report["product"] == "byteproof"
    assert report["organ"] == slug
    assert report["subject"] == "input.json"  # 只落 basename，不写本机绝对路径
    records = report["records"]
    assert records, slug

    counts = {"error": 0, "warn": 0, "info": 0}
    for record in records:
        assert record["rule_id"]
        assert record["verdict"] in counts
        assert record["basis_ref"]["rule_id"]
        assert record["basis_ref"]["rule_version"]
        counts[record["verdict"]] += 1
    assert report["summary"]["verdicts"] == counts
    assert report["summary"]["total"] == len(records)
    assert report["summary"]["blocking"] == counts["error"]
    assert rc == (1 if counts["error"] else 0)

    # 同输入两次运行逐字节一致（不留时钟、路径、随机序）。
    assert main(["check", slug, "--input", str(subject), "--json"]) == rc
    assert capsys.readouterr().out == first


def test_retired_organs_are_not_registered(capsys):
    main(["list", "--json"])
    slugs = {item["slug"] for item in json.loads(capsys.readouterr().out)}
    assert set(ORGANS) <= slugs  # 其他测试可能注册探针器官，不能假设注册表未被扩展
    retired = {
        "barcode-preflight", "bookmark-doctor", "browser-history-vault", "chart-integrity",
        "circuit-detective", "crsscope", "duplicate-docs", "fund-quarter-report",
        "subtitle-preflight", "thesis-audit", "timeseries-anomaly",
    }
    assert not (slugs & retired)
