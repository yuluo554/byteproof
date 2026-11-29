"""R2.1 单包验收：``pack inspect`` / ``pack accept`` / ``receipt verify``。

* :mod:`byteproof.pack.reader` —— 标准库 ``zipfile`` 只读装载真实 wheel/zip；
* :mod:`byteproof.pack.contract` —— manifest/profile/receipt 的运行期硬约束；
* :mod:`byteproof.pack.accept` —— profile 判定 + ``artifact-drift`` / ``config-drift`` 真实衔接 + 回执；
* :mod:`byteproof.pack.config_pair` —— 单包配置对适配（R2.1c）：``config/old.json`` / ``config/new.json``；
* :mod:`byteproof.pack.verify` —— ``receipt verify``（R2.1b）：重读重跑 + 第一处分歧；
* :mod:`byteproof.pack.store` —— ``.staging/`` -> 原子发布、四类后缀白名单。
"""

from __future__ import annotations

from . import contract, reader, store
from .accept import accept_and_write, accept_artifact, inspect_artifact

__all__ = [
    "accept_and_write",
    "accept_artifact",
    "inspect_artifact",
    "contract",
    "reader",
    "store",
]