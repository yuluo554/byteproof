"""R2.2a 双环境 harness（``tools/r2_double_env.py``）的判定面测试。

本文件锁四件事，逐条对应 R2.2a 的负控：

1. **profile 组装**：必需条目 hash 取自工件字节（不是某一侧声明）、budget 为零允许、
   器官/门检钉死、**不含本机绝对路径**、同输入双跑字节一致；
2. **单侧回执**：真实 wheel 在 profile 下 accepted，sender / receiver 两张回执的
   ``receipt_digest`` 相等（party 不进摘要），重验 match + rc0，双跑字节一致；
3. **双侧对照**：两个环境标签不同的侧 → ``compare`` rc0；任一实质差异 → rc1 且给出
   第一处分歧；同标签（同机双目录冒充两个环境）→ rc1；两侧不是同一份 wheel → rc1；
4. **rejected 口径**：必需条目 hash 改坏 → 回执 ``result.status=rejected``，
   ``receipt verify`` 仍是 ``match`` + rc0，``recompute.status=rejected`` ——
   **verify 的 match 只表示“被核回执被准确复现”，不表示工件 accepted**。

工件：本文件的 wheel 由 ``zipfile`` + 手写 ``RECORD`` 构造，是**真实 zip 容器**
（与 ``tests/test_r2_pack.py`` 同一套做法），不是“预解析 JSON 冒充工件”。
真正的 wheel 由 CI 的 build job 用 ``pip wheel`` 构建一次、再由两个 runner 各自读取，
见 ``.github/workflows/r2-double-env.yml``。
"""

from __future__ import annotations

import base64
import hashlib
import json
import sys
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "src"
TOOLS = ROOT / "tools"
for entry in (SRC, TOOLS):
    if str(entry) not in sys.path:
        sys.path.insert(0, str(entry))

from byteproof import cli  # noqa: E402
from byteproof.pack import contract  # noqa: E402

import r2_double_env as harness  # noqa: E402

DELIVERY = harness.DELIVERY_ID
WHEEL_NAME = "byteproof-0.1.0-py3-none-any.whl"
DIST = "byteproof-0.1.0.dist-info"
DEFAULT_MTIME = (2026, 1, 2, 3, 4, 5)
ENTRY_A = "byteproof/__init__.py"
ENTRY_B = "byteproof/data/artifact-drift.basis.json"


# ── 真实 wheel 夹具 ────────────────────────────────────────────────────────
def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _record_text(files, record_path):
    lines = []
    for path, data in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode().rstrip("=")
        lines.append("%s,sha256=%s,%d" % (path, digest, len(data)))
    lines.append("%s,," % record_path)
    return "\n".join(lines) + "\n"


def wheel_files():
    """只放两个 profile 必需条目 + 一份 dist-info：hash 与真实包里的规则包逐字节同源。"""
    basis = (SRC / "byteproof" / "data" / "artifact-drift.basis.json").read_bytes()
    return {
        ENTRY_A: b'__version__ = "0.1.0.dev0"\n',
        ENTRY_B: basis,
        DIST + "/METADATA": b"Metadata-Version: 2.1\nName: byteproof\nVersion: 0.1.0\n",
    }


def make_wheel(path, files=None, *, mtime=DEFAULT_MTIME):
    path = Path(path)
    payload = dict(files or wheel_files())
    record_path = "%s/RECORD" % DIST
    payload[record_path] = _record_text(payload, record_path).encode()
    with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
        for name in sorted(payload):
            info = zipfile.ZipInfo(name, date_time=mtime)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, payload[name])
    return path


def read_json(path: Path) -> dict:
    with Path(path).open("r", encoding="utf-8") as handle:
        return json.load(handle)


def write_json(path: Path, payload) -> Path:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True) + "\n")
    return path


def inspect(wheel, out_dir):
    """产品 ``pack inspect``：真实 wheel → manifest（bundle 的 artifacts 目录）。"""
    rc = cli.main(
        [
            "pack", "inspect",
            "--artifact", str(wheel),
            "--delivery-id", DELIVERY,
            "--out", str(out_dir),
            "--source-label", "r2-double-env fixture",
            "--build-command", "zipfile 构造",
        ]
    )
    assert rc == 0, "pack inspect 应 rc0，实际 %d" % rc
    return Path(out_dir) / ("%s.manifest.json" % DELIVERY)


def make_bundle(tmp_path, name="bundle", *, mtime=DEFAULT_MTIME):
    """按 workflow 的 bundle 形状组装：dist/<wheel> + artifacts/{manifest,profile}。"""
    bundle = Path(tmp_path) / name
    dist = bundle / "dist"
    artifacts = bundle / "artifacts"
    dist.mkdir(parents=True, exist_ok=True)
    artifacts.mkdir(parents=True, exist_ok=True)
    wheel = make_wheel(dist / WHEEL_NAME, mtime=mtime)
    manifest_path = inspect(wheel, artifacts)
    rc = harness.main(
        [
            "profile",
            "--manifest", str(manifest_path),
            "--wheel", str(wheel),
            "--out", str(artifacts),
        ]
    )
    assert rc == 0, "profile 模式应 rc0，实际 %d" % rc
    profile_path = artifacts / ("%s.profile.json" % DELIVERY)
    assert profile_path.is_file()
    return {
        "dir": bundle,
        "wheel": wheel,
        "manifest_path": manifest_path,
        "profile_path": profile_path,
    }


def run_side(bundle, out_dir, label, *, parties=harness.PARTIES):
    """一个“环境”的全部产物：sender / receiver 各一张回执 + verify + summary。"""
    for party in parties:
        rc = harness.main(
            [
                "accept",
                "--bundle", str(bundle["dir"]),
                "--out", str(out_dir),
                "--party", party,
                "--os-label", label,
            ]
        )
        assert rc == 0, "accept(%s) 应 rc0，实际 %d" % (party, rc)
    return Path(out_dir)


def run_compare(bundle, side_a, side_b, out_dir):
    return harness.main(
        [
            "compare",
            "--receipt-a", str(side_a),
            "--receipt-b", str(side_b),
            "--bundle", str(bundle["dir"]),
            "--out", str(out_dir),
        ]
    )


def tree_bytes(root: Path) -> dict:
    """目录树 → {相对路径: 字节}；用于“同输入双跑字节一致”的断言。"""
    return {
        path.relative_to(root).as_posix(): path.read_bytes()
        for path in sorted(root.rglob("*"))
        if path.is_file()
    }


@pytest.fixture
def bundle(tmp_path):
    return make_bundle(tmp_path)


@pytest.fixture
def two_sides(tmp_path, bundle):
    a = run_side(bundle, Path(tmp_path) / "run-a", "ubuntu-latest")
    b = run_side(bundle, Path(tmp_path) / "run-b", "windows-latest")
    return a, b


# ── 1. profile 组装 ────────────────────────────────────────────────────────
def test_profile_binds_required_entries_to_artifact_bytes(bundle):
    profile = read_json(bundle["profile_path"])
    contract.validate_profile(profile)

    assert profile["schema"] == "byteproof.r2.profile/1"
    assert profile["delivery_id"] == "BP-R2-DOUBLE-001"
    assert profile["policy"] == {"id": "byteproof.acceptance", "version": "1"}
    assert profile["scope"]["artifact_format"] == "wheel"

    manifest = read_json(bundle["manifest_path"])
    by_path = {entry["path"]: entry for entry in manifest["entries"]}
    rows = {row["path"]: row for row in profile["scope"]["required_entries"]}
    assert sorted(rows) == sorted([ENTRY_A, ENTRY_B])
    for path, row in rows.items():
        # hash 来自工件字节：与 manifest 重算值逐字相等，且等于 zip 内实际字节的 sha256
        assert row["sha256"] == by_path[path]["sha256"]
        assert row["sha256"] == _sha(wheel_files()[path])

    auditor = profile["scope"]["required_auditors"][0]
    assert auditor["organ"] == "artifact-drift"
    assert auditor["required"] is True
    assert auditor["input_adapter"] == "artifact-drift.container-facts/1"
    assert auditor["required_checks"] == ["drift-t12"]


def test_profile_allows_zero_metadata_noise(bundle):
    """两侧读同一份字节：任何元数据差异都是真差异，所以 budget 必须为空。"""
    profile = read_json(bundle["profile_path"])
    assert profile["allowances"]["metadata_facts"] == []
    assert profile["allowances"]["budget"] == []
    assert "T12" not in profile["allowances"]["budget"]
    assert profile["allowances"]["content_hash_change"] == "never"
    assert profile["allowances"]["unknown_entries"] == "block"
    assert profile["allowances"]["unknown_facts"] == "block"


def test_profile_has_no_host_paths_and_is_byte_deterministic(tmp_path, bundle):
    text = bundle["profile_path"].read_text(encoding="utf-8")
    assert str(ROOT) not in text
    assert str(Path(tmp_path)) not in text
    for value in harness._walk_strings(read_json(bundle["profile_path"])):
        assert not value.startswith("/"), value
        assert not (len(value) > 2 and value[1] == ":" and value[2] in "\\/"), value

    again = Path(tmp_path) / "again"
    rc = harness.main(
        [
            "profile",
            "--manifest", str(bundle["manifest_path"]),
            "--wheel", str(bundle["wheel"]),
            "--out", str(again),
        ]
    )
    assert rc == 0
    assert (again / bundle["profile_path"].name).read_bytes() == bundle["profile_path"].read_bytes()


def test_profile_refuses_wheel_that_is_not_the_manifest_artifact(tmp_path, bundle):
    """manifest 与 --wheel 不是同一份字节 → rc2，不生成 profile。"""
    other = make_wheel(Path(tmp_path) / WHEEL_NAME, mtime=(2026, 2, 3, 4, 5, 6))
    assert _sha(other.read_bytes()) != read_json(bundle["manifest_path"])["artifact"]["sha256"]
    out = Path(tmp_path) / "out"
    rc = harness.main(
        [
            "profile",
            "--manifest", str(bundle["manifest_path"]),
            "--wheel", str(other),
            "--out", str(out),
        ]
    )
    assert rc == harness.EXIT_USAGE
    assert not (out / ("%s.profile.json" % DELIVERY)).exists()


def test_bundle_discovery_refuses_wheel_manifest_mismatch(tmp_path, bundle):
    """bundle 内部自洽性：manifest 描述的 sha 与 dist/ 里的 wheel 不符 → accept rc2。"""
    broken = Path(tmp_path) / "broken-bundle"
    (broken / "dist").mkdir(parents=True)
    (broken / "artifacts").mkdir(parents=True)
    make_wheel(broken / "dist" / WHEEL_NAME, mtime=(2026, 3, 4, 5, 6, 7))
    (broken / "artifacts" / bundle["manifest_path"].name).write_bytes(bundle["manifest_path"].read_bytes())
    (broken / "artifacts" / bundle["profile_path"].name).write_bytes(bundle["profile_path"].read_bytes())

    rc = harness.main(
        ["accept", "--bundle", str(broken), "--out", str(Path(tmp_path) / "out"), "--party", "sender"]
    )
    assert rc == harness.EXIT_USAGE


# ── 2. 单侧回执 ────────────────────────────────────────────────────────────
def test_accept_is_accepted_and_party_is_outside_the_digest(tmp_path, bundle):
    out = run_side(bundle, Path(tmp_path) / "run", "ubuntu-latest")
    receipts = {}
    for party in harness.PARTIES:
        receipt = read_json(out / party / ("%s.receipt.json" % DELIVERY))
        contract.validate_receipt(receipt)
        assert receipt["status"] == "accepted"
        assert receipt["exit_code"] == 0
        assert receipt["party"]["side"] == party
        assert receipt["coverage"]["summary"] == {
            "required_auditor_checked": 1,
            "required_auditor_total": 1,
            "required_entry_checked": 2,
            "required_entry_total": 2,
            "status": "complete",
        }
        receipts[party] = receipt

        verify = read_json(out / party / ("%s.verify.json" % DELIVERY))
        contract.validate_verify(verify)
        assert verify["comparison"]["status"] == "match"
        assert verify["comparison"]["first_divergence"] is None
        assert verify["comparison"]["mismatch_count"] == 0
        assert verify["exit_code"] == 0
        assert verify["recompute"]["status"] == "accepted"
        assert verify["recompute"]["trusted_receipt_numbers"] is False
        assert verify["recompute"]["trusted_receipt_results"] is False

    # party 不进 receipt_digest：两张回执文件不同，摘要必须相同
    assert receipts["sender"]["receipt_digest"] == receipts["receiver"]["receipt_digest"]
    assert receipts["sender"]["receipt_digest"] == contract.receipt_digest(receipts["sender"])


def test_accept_is_byte_deterministic(tmp_path, bundle):
    """同一 bundle、同一标签双跑：回执 / verify / summary 逐字节相同。"""
    first = run_side(bundle, Path(tmp_path) / "run-1", "ubuntu-latest")
    second = run_side(bundle, Path(tmp_path) / "run-2", "ubuntu-latest")
    assert tree_bytes(first) == tree_bytes(second)


def test_accept_refuses_a_wheel_that_its_own_profile_rejects(tmp_path, bundle):
    """必需条目 hash 与工件不符 → 回执 rejected、accept 模式 rc1；harness 不得当 accepted 放行。"""
    bad = Path(tmp_path) / "bad-bundle"
    (bad / "dist").mkdir(parents=True)
    (bad / "artifacts").mkdir(parents=True)
    (bad / "dist" / WHEEL_NAME).write_bytes(bundle["wheel"].read_bytes())
    (bad / "artifacts" / bundle["manifest_path"].name).write_bytes(bundle["manifest_path"].read_bytes())

    profile = read_json(bundle["profile_path"])
    row = profile["scope"]["required_entries"][0]
    row["sha256"] = ("0" if row["sha256"][0] != "0" else "1") + row["sha256"][1:]
    write_json(bad / "artifacts" / bundle["profile_path"].name, profile)

    out = Path(tmp_path) / "out"
    rc = harness.main(["accept", "--bundle", str(bad), "--out", str(out), "--party", "sender"])
    assert rc == harness.EXIT_FAIL

    receipt = read_json(out / "sender" / ("%s.receipt.json" % DELIVERY))
    assert receipt["status"] == "rejected"
    assert receipt["result"]["blocking_reasons"] == ["required_entry_hash_mismatch"]
    assert receipt["result"]["error_count"] >= 1
    assert receipt["coverage"]["summary"]["required_entry_checked"] < 2

    # 回执被拒 ≠ 回执不可复现：verify 照样能 match+rc0 —— 这正是 R2.2 要写清的口径。
    verify = read_json(out / "sender" / ("%s.verify.json" % DELIVERY))
    assert verify["comparison"]["status"] == "match"
    assert verify["recompute"]["status"] == "rejected"
    assert verify["exit_code"] == 0


# ── 3. 双侧对照 ────────────────────────────────────────────────────────────
def test_compare_matches_two_environment_labels(tmp_path, bundle, two_sides):
    a, b = two_sides
    out = Path(tmp_path) / "cmp"
    rc = run_compare(bundle, a, b, out)
    assert rc == harness.EXIT_OK

    semantics = read_json(out / "semantics.json")
    assert semantics["schema"] == "byteproof.r2.double-env.semantics/1"
    assert semantics["match"] is True
    assert semantics["first_divergence"] is None
    assert semantics["mismatch_count"] == 0
    assert semantics["mismatches"] == []
    assert semantics["slot_total"] > 0
    assert all(item["ok"] for item in semantics["checks"])

    # 两侧 os_label 各自独立，且都自报同一交付
    assert semantics["sides"]["a"]["os_label"] == "ubuntu-latest"
    assert semantics["sides"]["b"]["os_label"] == "windows-latest"
    for side in ("a", "b"):
        for party in harness.PARTIES:
            block = semantics["sides"][side]["parties"][party]
            assert block["receipt"]["status"] == "accepted"
            assert block["verify"]["comparison"] == "match"
            assert block["verify"]["recompute_status"] == "accepted"

    # 两份 sender 回执摘要一致（同一 wheel + 同一 profile + 同一 party）
    assert (
        semantics["sides"]["a"]["parties"]["sender"]["receipt"]["receipt_digest"]
        == semantics["sides"]["b"]["parties"]["sender"]["receipt"]["receipt_digest"]
    )
    assert semantics["observed"]["receipt_bytes_equal"] == {"sender": True, "receiver": True}
    assert semantics["observed"]["verify_bytes_equal"] == {"sender": True, "receiver": True}


def test_compare_is_byte_deterministic(tmp_path, bundle, two_sides):
    a, b = two_sides
    out_a = Path(tmp_path) / "cmp-a"
    out_b = Path(tmp_path) / "cmp-b"
    assert run_compare(bundle, a, b, out_a) == harness.EXIT_OK
    assert run_compare(bundle, a, b, out_b) == harness.EXIT_OK
    assert (out_a / "semantics.json").read_bytes() == (out_b / "semantics.json").read_bytes()


def test_compare_detects_a_semantic_difference(tmp_path, bundle, two_sides):
    """B 侧 sender 回执的 findings 证据被改（并重封摘要）→ rc1 + 第一处分歧。"""
    a, b = two_sides
    tampered_dir = Path(tmp_path) / "run-tampered"
    for path in sorted(b.rglob("*")):
        if path.is_file():
            target = tampered_dir / path.relative_to(b)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(path.read_bytes())

    receipt_path = tampered_dir / "sender" / ("%s.receipt.json" % DELIVERY)
    receipt = read_json(receipt_path)
    receipt["findings"][0]["evidence"]["alignment"]["SAME"] += 1
    receipt["receipt_digest"] = contract.receipt_digest(receipt)
    contract.validate_receipt(receipt)  # 重封后仍是**自洽**的伪造回执
    write_json(receipt_path, receipt)

    summary_path = tampered_dir / "sender.summary.json"
    summary = read_json(summary_path)
    summary["receipt"]["sha256"] = _sha(receipt_path.read_bytes())
    summary["receipt"]["receipt_digest"] = receipt["receipt_digest"]
    write_json(summary_path, summary)

    out = Path(tmp_path) / "cmp"
    rc = run_compare(bundle, a, tampered_dir, out)
    assert rc == harness.EXIT_FAIL

    semantics = read_json(out / "semantics.json")
    assert semantics["match"] is False
    assert semantics["mismatch_count"] >= 1
    first = semantics["first_divergence"]
    assert first is not None
    assert first["sequence"] == semantics["mismatches"][0]["sequence"]
    assert first["party"] == "sender"
    assert first["kind"] == "findings"
    checks = {item["id"]: item for item in semantics["checks"]}
    assert checks["cross_party_digest_equal"]["ok"] is False


def test_compare_refuses_two_copies_of_one_environment(tmp_path, bundle, two_sides):
    """同机双目录冒充两个环境：os_label 相同 → rc1（不靠自报，也绝不静默放行）。"""
    a, _ = two_sides
    out = Path(tmp_path) / "cmp"
    rc = run_compare(bundle, a, a, out)
    assert rc == harness.EXIT_FAIL
    semantics = read_json(out / "semantics.json")
    checks = {item["id"]: item for item in semantics["checks"]}
    assert checks["distinct_env_labels"]["ok"] is False
    assert semantics["match"] is False


def test_compare_refuses_different_wheel_bytes(tmp_path, bundle, two_sides):
    """两侧读的不是同一份 wheel：摘要对不上 → rc1（不许把两份不同工件说成一致）。"""
    a, _ = two_sides
    other = make_bundle(tmp_path, "bundle-other", mtime=(2026, 5, 6, 7, 8, 9))
    assert other["wheel"].read_bytes() != bundle["wheel"].read_bytes()
    c = run_side(other, Path(tmp_path) / "run-other", "windows-latest")

    out = Path(tmp_path) / "cmp"
    rc = run_compare(bundle, a, c, out)
    assert rc == harness.EXIT_FAIL
    semantics = read_json(out / "semantics.json")
    checks = {item["id"]: item for item in semantics["checks"]}
    # a 侧来自 original bundle、c 侧来自 other bundle：只有一侧与 --bundle 对得上
    assert checks["same_wheel_a_sender"]["ok"] is True
    assert checks["same_wheel_b_sender"]["ok"] is False
    assert semantics["mismatch_count"] >= 1
    assert semantics["first_divergence"]["kind"] == "artifact"
    assert semantics["first_divergence"]["field"] == "identity.artifact.sha256"


def test_compare_requires_both_party_summaries(tmp_path, bundle):
    out = Path(tmp_path) / "side"
    run_side(bundle, out, "ubuntu-latest", parties=("sender",))
    rc = run_compare(bundle, out, out, Path(tmp_path) / "cmp")
    assert rc == harness.EXIT_USAGE


# ── 4. rejected 回执口径（verify match ≠ accepted）─────────────────────────
def test_caveat_locks_rejected_but_reproduced(tmp_path, bundle):
    """rejected 回执被准确复现：verify match + rc0，但 result / recompute 仍是 rejected。"""
    before = {path: _sha(path.read_bytes()) for path in sorted(bundle["dir"].rglob("*")) if path.is_file()}

    out = Path(tmp_path) / "caveat"
    rc = harness.main(["caveat", "--bundle", str(bundle["dir"]), "--out", str(out)])
    assert rc == harness.EXIT_OK

    summary = read_json(out / "caveat" / "summary.json")
    assert summary["schema"] == "byteproof.r2.double-env.caveat/1"
    assert summary["ok"] is True
    assert summary["receipt"]["result_status"] == "rejected"
    assert summary["receipt"]["exit_code"] == 1
    assert summary["verify"]["comparison"] == "match"
    assert summary["verify"]["recompute_status"] == "rejected"
    assert summary["verify"]["exit_code"] == 0
    assert summary["verify"]["first_divergence"] is None
    assert all(item["ok"] for item in summary["assertions"])

    # 口径就落在这三个字段的组合上：match + rc0 **且** rejected/rejected
    receipt = read_json(out / "caveat" / "receipt" / ("%s.receipt.json" % DELIVERY))
    verify = read_json(out / "caveat" / "verify" / ("%s.verify.json" % DELIVERY))
    assert receipt["status"] == "rejected"
    assert receipt["exit_code"] == 1
    assert verify["comparison"]["status"] == "match"
    assert verify["comparison"]["mismatch_count"] == 0
    assert verify["exit_code"] == 0
    assert verify["recompute"]["status"] == "rejected"
    assert verify["receipt_ref"]["status"] == "rejected"

    # 只读输入：bundle 一个字节都没动
    after = {path: _sha(path.read_bytes()) for path in sorted(bundle["dir"].rglob("*")) if path.is_file()}
    assert before == after


def test_caveat_only_tampers_a_copy_of_the_profile(tmp_path, bundle):
    """被改坏的 profile 是副本：bundle 里的 profile 仍是原 hash，且只改了一个字段。"""
    out = Path(tmp_path) / "caveat"
    assert harness.main(["caveat", "--bundle", str(bundle["dir"]), "--out", str(out)]) == harness.EXIT_OK

    original = read_json(bundle["profile_path"])
    tampered = read_json(out / "caveat" / ("%s.profile.json" % DELIVERY))

    original_hash = original["scope"]["required_entries"][0]["sha256"]
    tampered_hash = tampered["scope"]["required_entries"][0]["sha256"]
    assert tampered_hash != original_hash

    # 把副本的那一位改回去，两份 profile 必须逐键相等（= 只动了这一处）
    restored = json.loads(json.dumps(tampered))
    restored["scope"]["required_entries"][0]["sha256"] = original_hash
    assert restored == original

    summary = read_json(out / "caveat" / "summary.json")
    assert summary["tamper"]["where"] == "profile.scope.required_entries[0].sha256"
    assert summary["tamper"]["original_sha256"] == original_hash
    assert summary["tamper"]["replacement_sha256"] == tampered_hash
    # 被改的那一项就是 profile 的第一个必需条目
    assert original["scope"]["required_entries"][0]["path"] == summary["tamper"]["path"]


def test_receipt_verify_never_reports_rejected_as_accepted(tmp_path, bundle):
    """同一份 rejected 回执走产品 ``receipt verify``：exit_code 是“对照结论”的码，不是验收码。"""
    out = Path(tmp_path) / "caveat"
    assert harness.main(["caveat", "--bundle", str(bundle["dir"]), "--out", str(out)]) == harness.EXIT_OK

    verify = read_json(out / "caveat" / "verify" / ("%s.verify.json" % DELIVERY))
    receipt = read_json(out / "caveat" / "receipt" / ("%s.receipt.json" % DELIVERY))
    # 聚合退出码 0 只对应 comparison=match；工件的验收结论在 receipt.status / recompute.status
    assert contract.COMPARISON_EXIT[verify["comparison"]["status"]] == verify["exit_code"] == 0
    assert receipt["status"] == "rejected"
    assert verify["recompute"]["status"] == "rejected"
    assert verify["receipt_ref"]["status"] == "rejected"
