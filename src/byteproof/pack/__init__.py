"""R2.1a 单包验收 MVP：``pack inspect`` 与 ``pack accept``。

* :mod:`byteproof.pack.reader` —— 标准库 ``zipfile`` 只读装载真实 wheel/zip；
* :mod:`byteproof.pack.contract` —— manifest/profile/receipt 的运行期硬约束；
* :mod:`byteproof.pack.accept` —— profile 判定 + ``artifact-drift`` 真实衔接 + 回执；
* :mod:`byteproof.pack.store` —— ``.staging/`` -> 原子发布、四类后缀白名单。

``receipt verify`` 属 R2.1b，本包不实现。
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