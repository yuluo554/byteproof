# 契约

## 账本

`check` 输出 `product / organ / organ_version / subject / summary / records`。每条 `Record`
含 `rule_id / verdict / message / basis / path / evidence`；`verdict ∈ {error,warn,info}`，
`error` 必须有 `basis_ref(rule_id)`，否则 `Report` 判契约违约（rc3）。排序与去重确定性：
`records` 按 `(rule_id, verdict, path, message)` 排，`id` 重复即 rc3。

## 退出码

| rc | `check` | `pack` / `receipt` |
|---|---|---|
| 0 | 无阻断 | inspect coverage complete / accept accepted / verify comparison=match |
| 1 | 至少一条 error | rejected / incomplete / verify mismatch |
| 2 | 输入不合法（JSON、必填字段、不可读工件） | 工件/JSON/schema 输入面非法 |
| 3 | 契约违约（无依据 error、规则缺失、器官缺失、对象自相矛盾） | manifest 与重读不一致、摘要自相矛盾 |

`receipt verify` 的 rc0 只表示**被核回执被准确复现**；重算结论看 `recompute.status`，
交付结论看 `result.status`。`rejected` 回执被准确复现时 verify 仍是 rc0。

## R2 四对象

`docs/schemas/` 的四份 JSON Schema 是形状真值：`artifact-manifest.schema.json`、
`acceptance-profile.schema.json`、`acceptance-receipt.schema.json`、`receipt-verify.schema.json`。
`receipt_digest` 只覆盖 `identity + coverage + findings + result`，不含 `party` / `comparison`。
`verify` 不信任被核回执的任何数字：`trusted_receipt_numbers` / `trusted_receipt_results` 恒 false。

## 规则包

每器官一份 `src/byteproof/data/<slug>.basis.json`（`rule_id + 文本 + version`），随包分发。
`--basis` 优先，其次随包规则包，最后空规则包；空规则包下调用 `basis.ref` 抛 `RuleMissing`（rc3）。
`<slug>.thresholds.json` 是测试守门快照，运行期以代码常量为准。
