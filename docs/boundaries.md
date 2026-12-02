# 边界与不宣称

## 能力边界

- 活跃面固定 15 个器官 + `list/check/pack/receipt`；R2.3b 退场 11 个器官不重启。
- `pack` 只读装载 wheel/zip；tar / tar.gz 的 inspect rc2、accept rc3 是已登记边界。
- 单包验收只接 `artifact-drift`（容器事实）与 `config-drift`（单包配置对），
  其余器官由 `check` 提供账本，不宣称已接到真实工件适配层。
- `receipt verify` 不接 `--baseline`：带 baseline 的回执无法被复现，按 R2 审计记为 mismatch。
- 跨补丁 `reader.version` 未互验；双环境 CI 通过钉住 Python 3.12.10 规避，
  不是把差异"修好"。baseline 回执 verify=mismatch 按原样登记。

## 不宣称

- 不替代专家论证、合规审查或成因鉴定；`basis` 是登记键，不是规范原文逐字核对。
- `info` / `warn` 不是通过证明；`rejected` 也不是成因结论。
- 不宣称安全审计通过（Mimosa `scanner_enobufs`，覆盖 partial/inconclusive）。
- 不宣称跨环境、跨版本、跨补丁的字节级完全可复现；只对同一份 wheel 与同一套 profile 对撞。
- `errcode_atlas` 旧包保留模块入口，但旧 console script 已退役，不作为新入口推荐。
