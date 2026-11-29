"""``config-drift`` 真实适配（R2.1c）：单包内配置对 ``config/old.json`` / ``config/new.json``。

R2.1 系列只做「一个工件内部的真实字节」。本适配器把同一个 zip/wheel 里的两份配置快照
当作**配置变更包**（同一包内的旧值/新值）来审，**不是**两份独立交付物的双边对照：
没有第二个工件、没有第二份 manifest，也不声称“双边/双交付复验”。

三层职责固定，互不越界：

1. **读字节**：只用 ``zipfile`` 从真实工件按条目名读 ``config/old.json`` / ``config/new.json``；
   读到的字节必须与本次重读的条目 ``sha256`` / ``size_bytes`` 相等，否则契约违约（rc3）。
   不读预解析 diff，也不读 manifest 里声明的数字。
2. **结构 diff**：两棵 JSON 树做**叶子级**路径 diff（RFC 6901 JSON Pointer，数组用索引），
   产出 ``changed`` / ``added`` / ``removed`` 三类条目。
3. **值族标注**：每个差异值标注族（quantity / duration / decimal / bool / null / string），
   归一与比较调用器官自己的值族代数（``byteproof.auditors.config_drift.value``）——
   本层不判等、不分类、不给等级，那全是器官的判定。

器官输入形状就是它本来就吃的 ``{entries, params}``（见 ``docs/config-drift.md`` §1），
``params`` 恒为 ``{}``：本批**不给 profile 增加字段**。

限制（如实登记，见 ``docs/config-drift.md`` §1.1）：

* 只认 UTF-8 无 BOM 的 JSON 对象；顶层不是对象、JSON 非法、重复键、``NaN``/``Infinity``
  一律按输入不合法（rc2）拒绝，绝不静默当成“无差异”；
* 叶子级 diff：子树被标量替换时表现为 ``removed`` 若干叶子 + ``added`` 一个叶子；
* 空对象/空数组按不透明字样（``{}`` / ``[]``）参与比较；
* 值族只在**同族**内判等：``"1Gi"`` vs ``1073741824``（字符串 vs 数字）不判等；
* 一个字符串同时能按 quantity 与 duration 解析且两族值不同时，按路径提示
  （``/resources/``、``*Seconds`` 等）择一；没有提示则记 ``indeterminate
  (ambiguous_unit_family)`` —— 绝不静默判等。
"""

from __future__ import annotations

import hashlib
import json
import math
import re
import zipfile
from fractions import Fraction

from byteproof.auditors.config_drift.value import (
    REASON_AMBIGUOUS_UNIT,
    Indeterminate,
    ValueError_,
    parse_duration,
    parse_quantity,
)

from .contract import ContractBreach, InputInvalid

#: 适配器 ID：profile 的 ``required_auditors[].input_adapter`` 必须逐字等于它。
ADAPTER_ID = "config-drift.json-pair/1"

#: 单包配置对的两个成员：路径写死在契约里，不从 profile/manifest 里猜。
OLD_MEMBER = "config/old.json"
NEW_MEMBER = "config/new.json"
MEMBERS = (OLD_MEMBER, NEW_MEMBER)

#: JSON 数字字面量（只认这种形态：``1`` / ``1.0`` / ``1e3`` / ``-1.5e-3``）。
_DECIMAL_RE = re.compile(r"^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$")

#: 路径提示：这些段名/标记下的值按数量族还是时长族解析。
QUANTITY_MARKERS = ("/resources/", "/capacity", "/allocatable")
QUANTITY_SEGMENTS = ("memory", "cpu", "storage", "ephemeral-storage", "hugepages-")
DURATION_SEGMENTS = (
    "duration",
    "timeout",
    "ttl",
    "interval",
    "delay",
    "period",
    "grace",
    "deadline",
    "cooldown",
    "backoff",
)

#: 空容器的不透明字样（叶子级 diff 里它们没有子叶）。
EMPTY_OBJECT = "{}"
EMPTY_ARRAY = "[]"

#: 浮点为 inf/nan 时的原因码（``1e999`` 会被解析成 ``inf``，不是合法值）。
NON_FINITE_REASON = "non_finite_number"


class MemberMissing(Exception):
    """配置对成员不在工件里（或不是普通文件）：调用方按 incomplete 处理。"""

    def __init__(self, member: str) -> None:
        super().__init__(member)
        self.member = member


# ── 1. 读字节（真实 zip 条目，与本次重读的条目 sha 钉死）──────────────────────
def zip_member_bytes(archive_path: str, member: str, max_bytes: int):
    """从真实工件按条目名读原始字节；条目不存在返回 ``None``。

    有界读取：声明或实际超过 ``max_bytes`` 一律输入不合法（不读整份再截断）。
    """
    try:
        with zipfile.ZipFile(str(archive_path), "r") as archive:
            try:
                info = archive.getinfo(member)
            except KeyError:
                return None
            if info.filename.endswith("/"):
                return None
            if info.file_size > max_bytes:
                raise InputInvalid("%s 声明字节数 %d 超过 max_entry_bytes=%d" % (member, info.file_size, max_bytes))
            with archive.open(info) as stream:
                data = stream.read(max_bytes + 1)
    except (zipfile.BadZipFile, OSError, ValueError) as exc:
        raise InputInvalid("读取 %s 失败：%s: %s" % (member, type(exc).__name__, exc))
    if len(data) > max_bytes:
        raise InputInvalid("%s 实际字节数超过 max_entry_bytes=%d" % (member, max_bytes))
    return data


def _decode_json(member: str, raw: bytes):
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise InputInvalid("%s 不是 UTF-8 文本：%s" % (member, exc))
    try:
        document = json.loads(
            text, object_pairs_hook=_no_duplicate_keys, parse_constant=_reject_constant
        )
    except json.JSONDecodeError as exc:
        raise InputInvalid("%s 不是合法 JSON：%s" % (member, exc))
    if not isinstance(document, dict):
        raise InputInvalid("%s 顶层必须是 JSON 对象（实际 %s）" % (member, type(document).__name__))
    return document


def _no_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise InputInvalid("JSON 对象含重复键：%r" % (key,))
        result[key] = value
    return result


def _reject_constant(name):
    raise InputInvalid("JSON 含非标准常量 %s（NaN/Infinity 不是合法 JSON）" % name)


def load_pair(artifact: str, reading: dict):
    """读回两个配置成员并解析；字节必须与本次重读的条目一致。"""
    limits = reading.get("limits") or {}
    max_bytes = int(limits.get("max_entry_bytes") or 64 * 1024 * 1024)
    observed = {entry["path"]: entry for entry in reading["entries"]}
    documents = []
    for member in MEMBERS:
        entry = observed.get(member)
        if entry is None or entry.get("kind") != "file":
            raise MemberMissing(member)
        raw = zip_member_bytes(artifact, member, max_bytes)
        if raw is None:
            raise MemberMissing(member)
        # 钉死：适配层读到的字节必须就是本次重读的那份（不接受“两次读取之间变了”）。
        if len(raw) != entry["size_bytes"] or hashlib.sha256(raw).hexdigest() != entry["sha256"]:
            raise ContractBreach(
                "适配器重读的 %s 字节与本次重读条目不一致（两次读取之间工件发生变化）" % member
            )
        documents.append(_decode_json(member, raw))
    return documents[0], documents[1]


# ── 2. 结构 diff（JSON Pointer 叶子级）──────────────────────────────────────
def escape_pointer_token(token: str) -> str:
    """RFC 6901：``~`` -> ``~0``、``/`` -> ``~1``。"""
    return str(token).replace("~", "~0").replace("/", "~1")


def flatten_leaves(node, pointer: str = "", out: dict | None = None) -> dict:
    """把 JSON 树摊成 ``pointer -> 叶子值``；空容器按不透明字样留一个叶子。"""
    if out is None:
        out = {}
    if isinstance(node, dict):
        if not node:
            out[pointer] = EMPTY_OBJECT
        for key, value in node.items():
            flatten_leaves(value, "%s/%s" % (pointer, escape_pointer_token(key)), out)
    elif isinstance(node, list):
        if not node:
            out[pointer] = EMPTY_ARRAY
        for index, value in enumerate(node):
            flatten_leaves(value, "%s/%d" % (pointer, index), out)
    else:
        out[pointer] = node
    return out


def _same_leaf(left, right) -> bool:
    """同值且同型才算同一片叶子（``True == 1`` 不算）。"""
    return type(left) is type(right) and left == right


def diff_trees(old: dict, new: dict) -> list:
    """两棵树做叶子级 diff；条目按 pointer 的 UTF-8 字节序排列。"""
    old_leaves = flatten_leaves(old)
    new_leaves = flatten_leaves(new)
    entries = []
    for pointer in sorted(set(old_leaves) | set(new_leaves), key=lambda text: text.encode("utf-8")):
        in_old = pointer in old_leaves
        in_new = pointer in new_leaves
        if in_old and in_new:
            if _same_leaf(old_leaves[pointer], new_leaves[pointer]):
                continue
            entries.append(
                {
                    "path": pointer,
                    "kind": "changed",
                    "left": value_node(pointer, old_leaves[pointer]),
                    "right": value_node(pointer, new_leaves[pointer]),
                }
            )
        elif in_new:
            entries.append(
                {"path": pointer, "kind": "added", "left": None, "right": value_node(pointer, new_leaves[pointer])}
            )
        else:
            entries.append(
                {"path": pointer, "kind": "removed", "left": value_node(pointer, old_leaves[pointer]), "right": None}
            )
    return entries


# ── 3. 值族标注（归一交给器官）──────────────────────────────────────────────
def _last_segment(pointer: str) -> str:
    index = pointer.rfind("/")
    return pointer if index < 0 else pointer[index + 1 :]


def path_hint(pointer: str):
    """按路径提示值族：返回 ``"quantity"`` / ``"duration"`` / ``None``。"""
    lowered_segment = _last_segment(pointer).lower()
    if any(marker in pointer for marker in QUANTITY_MARKERS):
        return "quantity"
    if any(segment in lowered_segment for segment in QUANTITY_SEGMENTS):
        return "quantity"
    if any(segment in lowered_segment for segment in DURATION_SEGMENTS):
        return "duration"
    return None


def _quantity(text: str):
    """返回 ``(规范值, 不可判定原因)``。"""
    try:
        return parse_quantity(text), None
    except Indeterminate as exc:
        return None, exc.reason
    except ValueError_:
        return None, None


def _duration(text: str):
    try:
        return parse_duration(text), None
    except ValueError_:
        return None, None


def _decimal(text: str):
    stripped = text.strip()
    if not _DECIMAL_RE.match(stripped):
        return None
    try:
        return Fraction(stripped)
    except (ValueError, ZeroDivisionError):
        return None


def _number_text(value) -> str:
    if isinstance(value, int):
        return str(value)
    # 浮点只保留 Python 解析后的双精度文本（原始字面量已丢失，如实登记为限制）。
    return json.dumps(value)


def _text_node(pointer: str, text: str) -> dict:
    """字符串叶子 -> 值节点；判不出族时记 ``string``，两族皆能解析且不等记 indeterminate。"""
    if text == "":
        # 空串与 absent / explicit null 三态分开（器官 null 族的 empty 态）。
        return {"family": "null", "state": "empty"}
    hint = path_hint(pointer)
    quantity, quantity_reason = _quantity(text)
    duration, _ = _duration(text)
    decimal = _decimal(text)
    # 纯数字字符串先归十进制：这样 ``"1000"`` 与 JSON 数字 ``1000`` 同族可比。
    if decimal is not None:
        return {"family": "decimal", "raw": text}
    if hint == "quantity" and quantity is not None:
        return {"family": "quantity", "raw": text}
    if hint == "duration" and duration is not None:
        return {"family": "duration", "raw": text}
    if quantity is not None and duration is not None:
        if quantity == duration:
            return {"family": "quantity", "raw": text}
        return {"family": "unknown", "reason": REASON_AMBIGUOUS_UNIT, "raw": text}
    if quantity is not None:
        return {"family": "quantity", "raw": text}
    if duration is not None:
        return {"family": "duration", "raw": text}
    if quantity_reason is not None:
        return {"family": "unknown", "reason": quantity_reason, "raw": text}
    return {"family": "string", "raw": text}


def value_node(pointer: str, value) -> dict:
    """JSON 叶子 -> 器官值节点（``{family, raw}`` / ``{family: null, state}``）。"""
    if value is None:
        return {"family": "null", "state": "null"}
    if isinstance(value, bool):
        return {"family": "bool", "raw": "true" if value else "false"}
    if isinstance(value, float) and not math.isfinite(value):
        return {"family": "unknown", "reason": NON_FINITE_REASON, "raw": _number_text(value)}
    if isinstance(value, (int, float)):
        return {"family": "decimal", "raw": _number_text(value)}
    return _text_node(pointer, str(value))


# ── 组装器官输入 ────────────────────────────────────────────────────────────
def build_subject(artifact: str, reading: dict, params: dict | None = None) -> dict:
    """真实 zip -> ``{entries, params}``（器官输入形状，params 默认 ``{}``）。"""
    old, new = load_pair(artifact, reading)
    return {"entries": diff_trees(old, new), "params": dict(params or {})}