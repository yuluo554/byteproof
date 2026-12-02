"""唯一显式注册表：15 个活跃器官集中在此声明。

这是产品边界的机械定义：``list`` 输出、``check`` 分派和打包门都读它。
器官模块只声明自己的 ``PACK``，不自行注册；没有 importlib 扫描、没有 entry point，
新增/减少一个器官必须改这里。
"""

from __future__ import annotations

from typing import Tuple

from byteproof.auditors import (
    artifact_drift,
    cert_ledger,
    config_drift,
    contract_drift,
    depcheck_live,
    http_semantics,
    image_oracle,
    media_trace,
    media_type_check,
    merge_fidelity,
    mojibake_forensics,
    sqltrace,
    subset_audit,
    testdeck,
    version_audit,
)
from byteproof.core.registry import register

#: 活跃器官模块名（slug 字典序）。R2.3b 退场 11 个器官不得重启。
BUILTIN_MODULES: Tuple[str, ...] = (
    "artifact_drift",
    "cert_ledger",
    "config_drift",
    "contract_drift",
    "depcheck_live",
    "http_semantics",
    "image_oracle",
    "media_trace",
    "media_type_check",
    "merge_fidelity",
    "mojibake_forensics",
    "sqltrace",
    "subset_audit",
    "testdeck",
    "version_audit",
)

_MODULES = (
    artifact_drift,
    cert_ledger,
    config_drift,
    contract_drift,
    depcheck_live,
    http_semantics,
    image_oracle,
    media_trace,
    media_type_check,
    merge_fidelity,
    mojibake_forensics,
    sqltrace,
    subset_audit,
    testdeck,
    version_audit,
)

assert tuple(module.__name__.rsplit(".", 1)[-1] for module in _MODULES) == BUILTIN_MODULES

_loaded = False


def load() -> None:
    """按显式清单登记全部内置器官；重复调用幂等。"""
    global _loaded
    if _loaded:
        return
    for module in _MODULES:
        register(module.PACK)
    _loaded = True
