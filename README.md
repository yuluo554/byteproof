# byteproof

字节层缺陷取证引擎：给定工件与规则包，输出每条都挂 `rule_id + rule_version` 的可复算缺陷账本；不能唯一归因时如实说不能。

[![CI](https://github.com/yuluo554/byteproof/actions/workflows/ci.yml/badge.svg)](https://github.com/yuluo554/byteproof/actions/workflows/ci.yml) · Python 3.12+ · 运行期零第三方依赖

## 30 秒上手

```bash
pip install -e ".[dev]"
byteproof list
byteproof check artifact-drift --input samples/artifact-drift.minimal.json
byteproof check artifact-drift --input samples/artifact-drift.minimal.json --json
```

退出码：`0` 无阻断 / `1` 有阻断或交付不通过 / `2` 输入不合法 / `3` 契约违约。`--input -` 读 stdin。

## 能力表

15 个活跃器官按 slug 字典序注册；退场 11 个器官不重启。

| 器官 | 用途 | 依据口径 |
|---|---|---|
| `artifact-drift` · `config-drift` · `contract-drift` | 构建产物 / 配置 / 契约差异账本 | T1–T12、值族、R1–R7 规则登记 |
| `cert-ledger` · `subset-audit` | 证书台账与字体子集产物缺陷 | 卫生阈值、GSUB/GPOS 与覆盖分类 |
| `depcheck-live` · `http-semantics` · `version-audit` | 依赖引用点、HTTP 语义、版本约束 | exports 解析、RFC 9111、R1–R8 范围 |
| `media-trace` · `media-type-check` · `image-oracle` | MP4 时间轴、MIME 工件、图像呈现 | 容器结构、头部语义、方向矩阵 |
| `mojibake-forensics` · `sqltrace` | 乱码字节链与 SQL 血缘 | 每步字节证明、值/控制双通道 |
| `merge-fidelity` · `testdeck` | Merge 保真度与测试历史账本 | 机械树复算、JUnit 精确有理数分型 |
| `pack` · `receipt` | 真实工件验收与回执重验 | 四份 JSON Schema + 七轴对照 |

## 命令参考

| 命令 | 作用 |
|---|---|
| `byteproof list [--json]` | 列出 15 个已登记器官 |
| `byteproof check <slug> --input <file\|-> [--basis <file>] [--json]` | 单器官审计 → 缺陷账本 |
| `byteproof pack inspect --artifact <w\|z> --delivery-id <id> --out <dir>` | 只读装载真实 wheel/zip → manifest |
| `byteproof pack accept --artifact <f> --manifest <f> --profile <f> --out <dir>` | 按 profile 重读验收 → receipt |
| `byteproof receipt verify --artifact <f> --manifest <f> --profile <f> --receipt <f> --out <dir>` | 重读重跑 + 第一处分歧 → verify |
| `python -m byteproof.cli …` | 开发态等价入口 |
| `python -m errcode_atlas …` | 旧包模块入口仍可运行（旧 console script 已退役） |

旧 → 新逐项映射（含内部 API 与文档归属）见 [docs/migration.md](docs/migration.md)；契约见 [docs/contracts.md](docs/contracts.md)，边界见 [docs/boundaries.md](docs/boundaries.md)。

## 产物示例

```console
$ byteproof check artifact-drift --input samples/artifact-drift.minimal.json
byteproof :: artifact-drift 1 :: artifact-drift.minimal.json
[info] drift-cause — 最小原因集：空集（完全一致）；残留字节：0 :: <tree> (drift-cause@1)
合计 1 条，阻断 0 条（error=0 warn=0 info=1）
```

```json
{"product":"byteproof","organ":"artifact-drift","summary":{"error":0,"warn":0,"info":1},
 "records":[{"rule_id":"drift-cause","verdict":"info","path":"<tree>","basis":{"rule_id":"drift-cause","rule_version":"1"}}]}
```

## 边界与不宣称

- 不替代专家论证；`info` / `warn` 不是通过证明，`rejected` 不是成因结论。
- 不宣称规范原文已逐字核对；`basis` 是规则登记键，不是官方条号。
- 只支持 wheel/zip 只读装载；tar inspect rc2 / accept rc3 是已登记边界，未修成通过。
- baseline 回执 verify=`mismatch`、跨补丁 `reader.version` 未互验，均按 R2 审计如实登记。
- `receipt verify` rc0 只表示被核回执被准确复现；`recompute=accepted` 才表示重算通过。
- 安全审计未完成（Mimosa `scanner_enobufs`），不宣称通过安全审计。

## License

[MIT](LICENSE)
