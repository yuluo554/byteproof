# 旧 → 新迁移映射（R3.3）

CLI 与 JSON 契约**没有改名**：旧命令可直接照用。变化集中在注册表位置、宿主加载层、
过程文件归属与开发态入口。旧产物仍按 [contracts.md](contracts.md) 解释。

## 1. 器官（15 个活跃，逐项）

| # | 器官 slug | 旧入口 | 新入口 | 状态 |
|---|---|---|---|---|
| 1 | `artifact-drift` | `byteproof check artifact-drift …` | 同名 | 活跃 |
| 2 | `cert-ledger` | `byteproof check cert-ledger …` | 同名 | 活跃 |
| 3 | `config-drift` | 同名 | 同名 | 活跃 |
| 4 | `contract-drift` | 同名 | 同名 | 活跃 |
| 5 | `depcheck-live` | 同名 | 同名 | 活跃 |
| 6 | `http-semantics` | 同名 | 同名 | 活跃 |
| 7 | `image-oracle` | 同名 | 同名 | 活跃 |
| 8 | `media-trace` | 同名 | 同名 | 活跃 |
| 9 | `media-type-check` | 同名 | 同名 | 活跃 |
| 10 | `merge-fidelity` | 同名 | 同名 | 活跃 |
| 11 | `mojibake-forensics` | 同名 | 同名 | 活跃 |
| 12 | `sqltrace` | 同名 | 同名 | 活跃 |
| 13 | `subset-audit` | 同名 | 同名 | 活跃 |
| 14 | `testdeck` | 同名 | 同名 | 活跃 |
| 15 | `version-audit` | 同名 | 同名 | 活跃 |

15 个器官的模块路径仍是 `byteproof.auditors.<slug>`；判定函数、账本字段、退出码不变。
R2.3b 退场的 11 个器官（`barcode-preflight`、`bookmark-doctor`、`browser-history-vault`、
`chart-integrity`、`circuit-detective`、`crsscope`、`duplicate-docs`、`fund-quarter-report`、
`subtitle-preflight`、`thesis-audit`、`timeseries-anomaly`）**不重启**，不在注册表、样例与测试中。

## 2. 命令

| 旧命令 | 新命令 | 备注 |
|---|---|---|
| `byteproof list [--json]` | 同名 | 15 行，字典序 |
| `byteproof check <slug> --input … [--basis …] [--json]` | 同名 | 输出与 rc 语义不变 |
| `byteproof pack inspect …` | 同名 | 真 wheel/zip 只读装载 |
| `byteproof pack accept …` | 同名 | 四态结果不变 |
| `byteproof receipt verify …` | 同名 | rc0=match，不等于 accepted |
| `python -m byteproof.cli …` | 同名 | 开发态入口 |
| `python -m errcode_atlas …` | 保留 | 旧包真实能力，模块入口未退役 |

## 3. 内部 API

| 旧 | 新 |
|---|---|
| `byteproof.auditors.load_builtin()` 逐个 `importlib` 导入并自注册 | `byteproof.auditors.registry.load()` 显式导入 15 个模块并登记（幂等）；`load_builtin()` 仅为兼容调用入口 |
| 器官 `__init__.py` 中 `PACK = register(Pack(...))` | `PACK = Pack(...)`；注册统一由 `auditors/registry.py` 完成 |
| `byteproof.core.registry.load_entry_points()` | 删除（禁止动态发现） |
| `byteproof.cli.shipped_basis_path()` / `_load_basis()` / `_load_subject()` | `byteproof.io.shipped_basis_path()` / `load_basis()` / `load_subject()` |
| `byteproof.pack.accept.shipped_basis_path()` / `_data_dir()` | 删除，统一使用 `byteproof.io.shipped_basis_path()` |
| `core.registry.{Pack,PackMissing,get,all_packs,register}` | 路径不变（注册表机制）；器官清单只在 `auditors/registry.py` |

## 4. 文档与过程文件

| 旧位置 | 新位置 / 处置 |
|---|---|
| 根 `SKILL.md`（含机读契约块） | `docs/SKILL.md`，内容未改，`tests/test_contract.py` 双向校验 |
| `plan/`（16 个文件）、`AGENTS.md`、`_headers/` | 已归档到 ops `_workspace/r3-archive/byteproof/`，产品仓移除 |
| `docs/技术报告.md` | 同上归档，README 不再索引 |
| 旧门 `tools/check_sprint_layout.py` / `check_desensitized.py` / `verify_gates.py` / `check_release.py` | 删除；CI 不再依赖开发过程文件 |
| 各器官 `docs/<slug>.md`、`docs/r2-*.md` | 保留为能力与契约参考；入口统一从 README 开始 |

## 5. 不变的边界

四份 schema 版本（`byteproof.r2.profile/1` 等）、`check` 账本形状、退出码 0/1/2/3、
`receipt verify` 的 `match ≠ accepted`、tar inspect rc2/accept rc3、跨补丁
`reader.version` 未互验，均按 R2 审计如实登记，**未在重写中修成通过**。
