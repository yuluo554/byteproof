"""R2 结论落盘（R2.1a）：``.staging/`` 先写、校验通过才原子发布。

契约（``docs/r2-byteproof-contract.md`` §8/§9）：

* 输出目录只允许 ``<delivery_id>.{manifest,profile,receipt,verify}.json`` 与 ``.staging/``；
* 暂存文件与最终文件**同名**，先在 ``.staging/`` 写，schema + 语义 + 覆盖校验通过后
  才 ``os.replace`` 成最终件；
* 校验失败时半成品留在暂存区，**不动**上一次最终件。

所有拼路径的组件先做字符集/裸文件名校验，再用 ``resolve()`` + ``is_relative_to()``
确认落点仍在输出目录内（防 ``..`` 与符号链接逃逸）。
"""

from __future__ import annotations

import json
import os
from pathlib import Path

from .contract import (
    KINDS,
    OUTPUT_NAME_RE,
    STAGING_DIR,
    ContractBreach,
    InputInvalid,
    is_valid_delivery_id,
)

#: 文件名允许的字符集（与 delivery_id 一致，另加四个后缀需要的点与字母）。
_SAFE_NAME_CHARS = frozenset(
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-"
)


def _safe_file_name(delivery_id: str, kind: str) -> str:
    """由已校验的 ``delivery_id`` + 固定后缀拼出裸文件名，并二次校验字符集。"""
    if kind not in KINDS:
        raise ContractBreach("未知结论文件类型：%s" % kind)
    if not is_valid_delivery_id(delivery_id):
        raise ContractBreach("落盘 delivery_id 非法：%r" % (delivery_id,))
    name = "%s.%s.json" % (delivery_id, kind)
    if not name or name in (".", ".."):
        raise ContractBreach("落盘文件名非法：%r" % (name,))
    if any(character not in _SAFE_NAME_CHARS for character in name):
        raise ContractBreach("落盘文件名含非法字符：%r" % (name,))
    if Path(name).name != name or Path(name).is_absolute():
        raise ContractBreach("落盘文件名必须是裸文件名：%r" % (name,))
    return name


def _base_dir(out_dir: str) -> Path:
    base = Path(out_dir).expanduser().resolve()
    if base.exists() and not base.is_dir():
        raise InputInvalid("输出路径不是目录：%s" % out_dir)
    return base


def _checked_child(parent: Path, name: str) -> Path:
    """``parent/name`` 的真实路径必须仍是 ``parent`` 的直接子项。"""
    parent_real = parent.resolve()
    child = parent_real.joinpath(name).resolve()
    if not child.is_relative_to(parent_real) or child.parent != parent_real:
        raise ContractBreach("落盘路径越出输出目录：%r" % (str(child),))
    return child


def _check_output_file(path: Path) -> None:
    if not path.is_file():
        raise InputInvalid("输出目录含非文件条目：%s" % path.name)
    match = OUTPUT_NAME_RE.match(path.name)
    if match is None or not is_valid_delivery_id(match.group("id")):
        raise InputInvalid(
            "输出目录只允许 <delivery_id>.{manifest,profile,receipt,verify}.json，发现：%s"
            % path.name
        )


def check_output_dir(out_dir: str) -> None:
    """输出目录只允许四类后缀 + ``.staging/``；任何异物都是输入不合法。"""
    base = _base_dir(out_dir)
    if not base.exists():
        return
    for entry in sorted(base.iterdir()):
        if entry.is_dir():
            if entry.name != STAGING_DIR:
                raise InputInvalid("输出目录含非契约子目录：%s（只允许 .staging/）" % entry.name)
            for sub in sorted(entry.iterdir()):
                _check_output_file(sub)
            continue
        _check_output_file(entry)


def serialize(payload) -> str:
    """四类结论文件的唯一序列化公式（落盘与重算摘要共用同一份字节形态）。"""
    return json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True) + "\n"


def _write_staging(base: Path, delivery_id: str, kind: str, payload) -> tuple:
    name = _safe_file_name(delivery_id, kind)
    check_output_dir(str(base))
    base.mkdir(parents=True, exist_ok=True)
    staging_dir = _checked_child(base, STAGING_DIR)
    staging_dir.mkdir(exist_ok=True)
    staging = _checked_child(staging_dir, name)
    final = _checked_child(base, name)
    with staging.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(serialize(payload))
    return staging, final


def stage_and_publish(out_dir: str, delivery_id: str, kind: str, payload, validate=None) -> str:
    """先写暂存件，校验通过才原子替换最终件；失败不覆盖旧最终件。"""
    staging, final = _write_staging(_base_dir(out_dir), delivery_id, kind, payload)
    if validate is not None:
        validate(payload)
    os.replace(staging, final)
    return str(final)


def stage_only(out_dir: str, delivery_id: str, kind: str, payload) -> str:
    """只写暂存件、**不发布**（``receipt verify`` 的 invalid/breach 诊断路径）。

    契约 §9.2：contract_breach / invalid_input 不是正式结论，半成品只留在
    ``.staging/``；同名暂存件会被下一次成功运行替换。写入失败不抛（诊断不能
    反过来把真正的失败码改掉），返回路径或空串。
    """
    try:
        staging, _ = _write_staging(_base_dir(out_dir), delivery_id, kind, payload)
    except (OSError, ValueError, ContractBreach):
        return ""
    return str(staging)


def read_json_object(path: str, label: str) -> dict:
    """读入一个 JSON 对象（调用方给定的输入文件路径就是它要读的那个文件）。"""
    source = Path(path)
    if not source.is_file():
        raise InputInvalid("%s 文件不存在：%s" % (label, path))
    try:
        with source.open("r", encoding="utf-8") as handle:
            data = json.load(handle)
    except json.JSONDecodeError as exc:
        raise InputInvalid("%s 不是合法 JSON：%s" % (label, exc))
    except OSError as exc:
        raise InputInvalid("%s 不可读：%s" % (label, exc))
    if not isinstance(data, dict):
        raise InputInvalid("%s 必须是 JSON 对象" % label)
    return data