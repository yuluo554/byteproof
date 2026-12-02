"""``check`` 的输入装配：subject / basis / 展示标签。

调用形态唯一：``byteproof check <slug> --input <file|-> [--basis <file>]``。
规则来源优先级：``--basis`` > 随包规则包 ``data/<slug>.basis.json`` > 空规则包。
"""

from __future__ import annotations

import json
import os
import sys

from byteproof.core.basis import Basis

#: 随包规则包目录（相对本包，拆包安装后仍成立）。
DATA_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "data")


def shipped_basis_path(slug: str):
    """器官随包规则包路径；没有就返回 ``None``（不是错误，只是没带规则包）。"""
    path = os.path.join(DATA_DIR, "%s.basis.json" % slug)
    return path if os.path.isfile(path) else None


def load_basis(path, slug: str) -> Basis:
    if path:
        return Basis.from_json(path)
    shipped = shipped_basis_path(slug)
    if shipped is not None:
        return Basis.from_json(shipped)
    return Basis.empty()


def load_subject(source: str) -> dict:
    if source == "-":
        data = json.load(sys.stdin)
    else:
        with open(source, "r", encoding="utf-8") as handle:
            data = json.load(handle)
    if not isinstance(data, dict):
        raise ValueError("输入必须是 JSON 对象")
    return data


def subject_label(source: str) -> str:
    """只取 basename，不把本机绝对路径写进账本。"""
    if source == "-":
        return "<stdin>"
    return os.path.basename(source)
