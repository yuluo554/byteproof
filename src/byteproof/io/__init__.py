"""宿主输入层：输入 JSON / stdin、随包规则包与输出文件名标签。

这一层只做「把宿主的字节变成器官能消费的对象」：不判定、不读器官、不写文件。
器官仍不读文件；CLI 与 pack 共用这里的规则包解析，避免两份实现漂移。
"""

from byteproof.io.inputs import (
    DATA_DIR,
    load_basis,
    load_subject,
    shipped_basis_path,
    subject_label,
)

__all__ = ["DATA_DIR", "load_basis", "load_subject", "shipped_basis_path", "subject_label"]
