# PORTING.md — 把 legacy Python 器官移植成 Rust（给移植者/子 Agent 的手册）

目标：**逐字节等价**。legacy（只读 Python 克隆）与 Rust CLI 在同一输入下的 stdout / stderr / 退出码必须完全一致。

## 0. 目录与位置

| 是什么 | 在哪 |
|---|---|
| legacy Python（只读 oracle，绝不修改） | `C:\Users\ASUS\.minimax\bunny\spaces\GitHub-公开项目-Rust-重写-3006807f-044e-4042-ad93-8e1c1ffef181\artifacts\1ce43a91-公开仓库盘点与-100-目标定义\repos\byteproof` |
| Rust 主工作区 | `...\artifacts\rewrite\byteproof`（crate：`crates/organ-core` 框架、`crates/byteproof-core` 器官+R2、`crates/byteproof-cli` 二进制） |
| 要移植的 Python | `repos/byteproof/src/byteproof/auditors/<snake>/…`（入口：`__init__.py` 的 PACK + `audit.py` 或 `api.py` 的 `evaluate`） |
| 随包规则包（已嵌入） | `crates/byteproof-core/data/<slug>.basis.json` = legacy `src/byteproof/data/<slug>.basis.json` 的逐字节副本（**不要改**） |
| 冻结清单 | `crates/byteproof-core/data/packs.json`（= legacy `list --json`，**不要改**） |

## 1. 你要写的文件

只改这些文件：

```text
crates/byteproof-core/src/organs/<snake>.rs        （把一个器官的一个或多个 Python 文件移植进来）
crates/byteproof-core/src/organs/<snake>/…         （可选：器官内再拆子模块）
crates/byteproof-core/tests/<snake>.rs             （可选：Rust 侧单元测试）
```

**不要改** `crates/organ-core/**`、`crates/byteproof-core/src/{lib,cli,records,registry,data}.rs`、`crates/byteproof-core/data/*`、`crates/byteproof-cli/**`。
需要新依赖（crate）时：只在 `crates/byteproof-core/Cargo.toml` 的 `[dependencies]` 加，并在交付说明里写明；能用标准库就别加。
其它器官的 `organs/*.rs` 不要动（别人在改）。

## 2. 器官契约

```rust
pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError>
```

- 器官是**纯函数**：不读文件/环境变量/时钟/网络（Python 里也不读；阈值常量直接搬进 Rust）。
- 错误分两类（legacy `main` 的捕获顺序）：
  - `OrganError::value_error(msg)` → 退出码 2，stderr `输入不合法：<msg>`（Python 里是 `ValueError` 及其子类，包括 `InputInvalid`、`ContractError_(ValueError)` 等）。
  - `OrganError::contract_error(msg)` / `rule_missing(msg)` → 退出码 3，stderr `<Name>: <msg>`（`ContractError` / `RuleMissing`）。
  - `OrganError::input("Name", msg)` 可指定任意退出码 2 的异常名（stderr 仍是 `输入不合法：<msg>`）。
  - `OrganError::contract("SomeError", msg)` → 退出码 3，stderr `SomeError: <msg>`（只有 legacy 真的抛非 ValueError 的契约异常时才用）。
- 取依据只有一条路：`basis.rule_ref(rule_id)`（缺失 → `RuleMissing`，退出码 3）。等价于 legacy `basis.ref(rule_id)`。
- 记录只通过 `crate::records` 构造（见 §3），这样的 id / 键序 / 降级语义与 legacy 完全一致。
- 最终 `Report::byteproof(...)` 由 CLI 组装并校验（verdict 词表 error/warn/info、阻断必须有 basis_ref、id 重复 → exit 3、按 (rule_id, verdict, path, message) 排序）。

## 3. `byteproof_core` 现成 API（`use crate::records::{rec, ev, ERROR, WARN, INFO};`）

```rust
// 最常见：等价于 Python
//   Record(rule_id=rid, verdict=…, message=…, basis=basis.ref(rid), path=…, evidence={…})
records.push(rec(
    basis, "organ-some-rule", ERROR, &message, &path,
    ev(vec![("key", JsonValue::str(x)), ("n", JsonValue::Int(3))]),
)?);

// 已经拿到 RuleRef：records::make_record(rule_ref, verdict, msg, path, evidence)
```

- `rec(...)` 内部：`basis.rule_ref(rid)?` → `Record::new("rule_id", rid, verdict, message)` → `.id_suffix(path or "-")` → `.rule_basis(&rule)` → `.extra("path", path)` → `.evidence_entries(evidence)`。
- **降级语义**（legacy `Record.__post_init__`）：`rule_ref` 的 version 为空/空白 → verdict 强制 `info`，message 追加 `（依据缺版本：rule_id=<rid> 无 rule_version，按契约降级为 info）`。`rec`/`make_record` 已实现，别自己再做一遍。
- `records::ev(vec![("k", v)]) -> Vec<(String, JsonValue)>` 只是便捷构造；也可直接 `vec![("k".to_string(), v)]`。
- 常量：`crate::records::{ERROR, WARN, INFO}` = `"error"` / `"warn"` / `"info"`。

## 4. `organ_core::json::JsonValue` 速查（对应 Python dict/list/str/int/float/bool/None）

```rust
use organ_core::json::{self, JsonValue};

v.get("k")                  // Option<&JsonValue>（缺键 = None）
v.get("k").and_then(|x| x.as_str())   // 仅 str
v.get("k").and_then(|x| x.as_bool())  // 仅 bool
v.get("k").and_then(|x| x.as_i64())   // 仅 Int
v.get("k").and_then(|x| x.as_f64())   // Int 也转 f64；Bool 不算数值
v.get("k").and_then(|x| x.as_array()) // Option<&[JsonValue]>
v.get("k").and_then(|x| x.as_object())// Option<&[(String, JsonValue)]>
v.get_idx(i)                // list[i]
v.as_str() / as_array() / as_object() / is_null()
v.truthy()                  // Python bool(v)：None/False/0/0.0/""/[]/{} 为假
v.type_name()               // "None"/"bool"/"int"/"float"/"str"/"list"/"dict"

v.py_repr()                 // Python repr(v)：str 带单引号、None/True/False、list/dict 递归
json::py_str(&v)            // Python str(v)
json::py_repr_str("abc")    // Python repr("abc") = "'abc'"
json::format_float_python(f)// Python repr(float)

JsonValue::Null / Bool(b) / Int(i64) / Float(f64) / Str(String::from("x")) / Array(vec![..])
JsonValue::obj(vec![("k", JsonValue::Int(1))])        // 有序对象（键序 = Python dict 插入序！）
JsonValue::str("x")          // Str
```

数值/字符串细节：

- **int 与 float 必须分开**：Python 里 `1.0` 输出 `1.0`，`1` 输出 `1`。Rust 侧把 Python 里是 float 的量存成 `JsonValue::Float`（哪怕值是整数），int 存 `JsonValue::Int`。
- Python 的 `//`、`%` 对负数向负无穷取整（Rust `/ %` 向零）：自己写 `py_floordiv` / `py_mod`。
- Python `round(x)`（无 ndigits）= 四舍六入五成双 → `x.round_ties_even()`；`round(x, n)` → `organ_core::num::py_round`；`"%.4f" % x` → `organ_core::num::py_format_fixed(x, 4)`。
- `sorted(xs)`：字符串按 Unicode 码点（Rust `str::cmp` 一致）；数字 / tuple 自己写比较器（`Vec::sort_by` 稳定，与 Python 一致）。
- `x or default` → `if v.truthy() { v } else { default }`。
- `str.strip()`：Python 也剥 `\x1c-\x1f`；需要精确时自己写 `py_strip`。
- `int(s)` / `float(s)` 解析失败 → Python 抛 `ValueError`（exit 2），文案照抄（`OrganError::value_error`）。
- 集合去重 + 排序：`BTreeSet` / `sort(); dedup()`。
- 字典合并 / update：保留首次插入位置（用 `Vec<(String, JsonValue)>` + `set/extend`）。
- **bool 是 int 的子类**：Python `isinstance(True, int) == True`。写 `isinstance(v, (int, float))` 的校验时要把 Bool 算进去，并在“排除布尔”时显式排除；但 `isinstance(v, int)` 为真的 Bool 在算术/格式化里是 `True`/`1`，要逐处对照。

## 5. 移植纪律（照做，别即兴）

1. **逐行对照** Python 实现移植：函数 → 函数，条件顺序、错误文案、错误类名、默认值、边界判断都 1:1。
2. 错误文案里的 `%r` 用 `py_repr()` / `py_repr_str()`，`%s` 用 `json::py_str()`。
3. 浮点输出别自己 `format!`：用 `JsonValue::Float` 让写出器产 Python repr；消息里的 `%.Nf` 用 `num::py_format_fixed`。
4. 不要“顺手优化”语义（排序、去重、错误优先级、消息措辞）。
5. 不确定 Python 行为时**直接跑 legacy 验证**（见 §6），不要猜。
6. 保持 legacy 的“先校验后计算”顺序：输入校验失败必须抛 exit 2，且文案一致。
7. 大函数可拆，但对外只有一个 `pub fn evaluate`；子模块用 `mod` 文件放 `organs/<snake>/`。

## 6. 验证循环（每改一次就跑）

在 kit 根目录（有 `Cargo.toml` 与 `harness/`）：

```powershell
cargo build --release                 # 产出 target\release\byteproof.exe
python harness\check_organ.py <slug>               # samples + corpus: json / text / stdin 三口径逐字节对比
python harness\check_organ.py <slug> --modes json  # 只比 --json（快）
python harness\gen_corpus.py <slug>                # （可选）用 legacy pytest 现场采集更多 subject 到 corpus\<slug>\
```

- `check_organ.py` 打印每条 case 的 PASS/FAIL、首个差异字节偏移、两侧上下文；全过时最后一行 `== <slug>: N cases, N pass, 0 fail ==`。
- 手工看某条：在 legacy 目录 `PYTHONPATH=<legacy>\src; $env:PYTHONIOENCODING='utf-8'; python -m byteproof.cli check <slug> --input <file> --json` 对比 `target\release\byteproof.exe check <slug> --input <file> --json`。
- 鼓励**自己造边界用例**塞进 `corpus\<slug>\*.json`（坏输入、缺字段、类型错、空数组、边界数值、Unicode/中文/引号/换行、极值……），两边 CLI 一比就知道对不对。**语料是唯一真相**。
- 直接读 legacy 测试 `repos/byteproof/tests/test_<slug>.py` 里的断言（行为规格）。

## 7. 交付

1. 你的器官文件（`crates/byteproof-core/src/organs/…`），`cargo build --release` 通过、无新 warning。
2. `check_organ.py <slug>` 全部 PASS（写明 case 数）。
3. 回复里一张短表：器官 / 移植的 Python 行数 / Rust 行数 / diff case 数（通过/总数）/ 已知偏差 / 新增依赖。
