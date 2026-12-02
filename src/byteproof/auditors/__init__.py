"""器官包：每个器官一个子包，清单由 :mod:`byteproof.auditors.registry` 唯一声明。

器官只声明 ``PACK`` / ``evaluate``，不自行注册；本包保留 ``load_builtin()`` 作为
CLI 与测试的显式初始化入口（幂等，内部只调用唯一注册表）。
"""

from __future__ import annotations

from byteproof.auditors.registry import BUILTIN_MODULES, load


def load_builtin() -> None:
    """登记 15 个活跃器官（幂等）；退场器官不在清单里，不会被重新启动。"""
    load()


__all__ = ["BUILTIN_MODULES", "load_builtin"]
