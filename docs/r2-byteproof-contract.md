# byteproof R2 · 双边工件验收契约

> **状态：R2.1a 单包验收 MVP 已实现。** `pack inspect` / `pack accept` 已是可运行的
> 产品命令（真实 wheel/zip 只读装载 + 单侧 acceptance-receipt）；`receipt verify`
> **仍属 R2.1b，未实现**。四份 JSON Schema 在本批之前锁死形状，本批**未改**任何 schema。
>
> 唯一产品亮点：**交付双方用同一份验收约定，各自离线生成同一张验收回执；争议定位到
> 工件条目、字段或字节。** 不是泛化“缺陷账本”，也不是以预解析 JSON 冒充真实工件读取。
>
> 真实样本与实测见 [`r2-artifact-gate.md`](r2-artifact-gate.md)；器官边界见
> [`r2-organ-boundaries.md`](r2-organ-boundaries.md)。

## 0. 本批范围（R2.1a）

| 项 | R2.1a 状态 |
|---|---|
| `pack inspect` | ✅ 实现：`zipfile` 只读装载 wheel/zip、条目原始字节 sha256、容器事实、RECORD 核对、覆盖三态 |
| `pack accept` | ✅ 实现：profile 必需条目/器官、`artifact-drift` 真实衔接、receipt 三态 + `receipt_digest` |
| `receipt verify` | ⛔ 未实现（R2.1b）：不做第二侧重读对照，不产出 `.verify.json` |
| 核心 6 适配 | 只接通 `artifact-drift`（真实 wheel/zip）；其余 5 个若被 profile 必需 → `incomplete`（`reader_missing`） |
| 第二干净环境 | ⛔ 未做（R2.2）：本批所有实测均为同机，不构成“双边/双机”声明 |
| 四份 schema | 未改；运行时校验按同一组硬约束实现（`src/byteproof/pack/contract.py`） |

## 1. 主链路与职责

```text
pack inspect    只读打开真实工件 → manifest（条目、内容 hash、格式事实、读取器、覆盖）
  ↓
pack accept     读取 profile → 选择必需器官 → 判定允许差/阻断差 → receipt
  ↓
receipt verify  在另一侧重读原工件与 profile → 重跑 → 对照回执 → verify
```

- 读取器负责字节 → 条目事实；器官只判已结构化的工件事实；profile 决定验收政策。
- 器官不读路径、不联网、不读时钟、不自行决定接收结论（`docs/byteproof.md` §2、§4）。
- R2.1a 实现前两条（`pack inspect` / `pack accept`）；`receipt verify` 仍只有契约与
  schema，命令属 R2.1b。R2.1a 的实测命令、适配层事实过滤与边界见
  [`r2-artifact-gate.md`](r2-artifact-gate.md) §10。

## 2. 四对象与落盘

| 对象 | schema | 文件名 | 作用 |
|---|---|---|---|
| artifact-manifest | `byteproof.r2.manifest/1` | `<delivery_id>.manifest.json` | 工件身份、规范条目 ID、内容 hash、格式事实、覆盖/未读区域 |
| acceptance-profile | `byteproof.r2.profile/1` | `<delivery_id>.profile.json` | 验收范围、必需条目/器官、允许差、budget、政策版本 |
| acceptance-receipt | `byteproof.r2.receipt/1` | `<delivery_id>.receipt.json` | accepted/rejected/incomplete、覆盖矩阵、缺陷位置/规则/证据、双方对照 |
| receipt-verify | `byteproof.r2.verify/1` | `<delivery_id>.verify.json` | 从真实工件 + profile 重读重跑，第一处分歧 |

输出目录只允许上述四类后缀；暂存区固定为 `.staging/`，文件与最终发布**同名**：

```text
<out>/
  BP-R2-WHEEL-001.manifest.json
  BP-R2-WHEEL-001.profile.json
  BP-R2-WHEEL-001.receipt.json
  BP-R2-WHEEL-001.verify.json
  .staging/
    BP-R2-WHEEL-001.manifest.json
    BP-R2-WHEEL-001.profile.json
    BP-R2-WHEEL-001.receipt.json
    BP-R2-WHEEL-001.verify.json
```

## 3. artifact-manifest

| 字段 | 必需 | 含义 |
|---|---|---|
| `schema` | 是 | 常量 `byteproof.r2.manifest/1` |
| `delivery_id` | 是 | 交付逻辑 ID；不得含冒号；拒绝 Windows 保留设备名（§8） |
| `real_artifact` | 是 | `true` = 条目事实来自真实工件字节；`false` 只能作契约示意 |
| `derived_from` | 是 | `source` / `build_command` / `wheel_filename`；不得写本机绝对路径 |
| `artifact` | 是 | `filename` / `format`（wheel/zip/tar/tar.gz）/ `size_bytes` / `sha256` |
| `reader` | 是 | 读取器 `id` / `version` / `implementation` / `mode=read-only` |
| `reader.artifact_sha256_before` / `after` | 是 | 读取前后整件 sha256；必须与 `artifact.sha256` 相等 |
| `reader.artifact_unchanged` | 是 | 常量 `true`；只读门 |
| `format_facts` | 是 | 工件级格式事实；wheel 必须含 RECORD 核对结果 |
| `coverage` | 是 | 覆盖状态、条目数、未读区域、不支持区域、读取上限 |
| `entries` | 是 | 规范条目清单：`id` / `path` / `kind` / `size_bytes` / `sha256` / `facts` |

**规范条目 ID**：

```text
<format>:<artifact.sha256>!/<path>
例：wheel:576be7…b9a1!/byteproof/__init__.py
```

- `path` 是归档内相对路径，正斜杠；不得绝对、不得含冒号或反斜杠、不得含 `.`/`..` 段。
- 条目按 `path` 的 UTF-8 字节序严格递增；`path` 与 `id` 各自唯一。
- 内容 hash 一律为条目原始字节的 sha256（不是压缩后字节）。
- `facts` 是读取器抽取的容器/格式事实（如 `zip.compress_type` / `zip.mtime` /
  `zip.crc32` / `zip.external_attr`）；器官只消费其声明过的键，适配层必须过滤。

**覆盖语义**：

- `coverage.status=complete` ⇒ `entries_read == entries_total`、`unread_regions=[]`、
  `unsupported=[]`；wheel 还必须 `wheel.record_verified=true` 且 `record_mismatches=[]`。
- 任一读取失败、加密条目、未知压缩、超限、RECORD 对不上 ⇒
  `coverage.status=incomplete`，并在 `unread_regions` / `unsupported` 留具体区域。
- **未覆盖区域不得用空结果冒充通过**：manifest incomplete 时回执不得为 accepted。

## 4. acceptance-profile

| 字段 | 必需 | 含义 |
|---|---|---|
| `schema` | 是 | 常量 `byteproof.r2.profile/1` |
| `delivery_id` | 是 | 与同一批四文件一致 |
| `policy.id` / `policy.version` | 是 | `byteproof.acceptance` / `1`；未知政策不得默认接受 |
| `scope.artifact_format` | 是 | wheel/zip/tar/tar.gz |
| `scope.required_entries` | 是 | 至少 1 项：`path` + `sha256` + `reason`；以内容 hash 而非某一侧整件 hash 绑定 |
| `scope.required_auditors` | 是 | 至少 1 个器官；`required=true`，钉住 `version`、`input_adapter`、`required_checks` |
| `scope.optional_auditors` | 否 | `required=false`；未被 profile 调用不得进入验收分母 |
| `allowances.metadata_facts` | 是 | 允许的容器元数据噪声：`fact` + `class`（T1–T11） |
| `allowances.budget` | 是 | 传给 `artifact-drift` 的类别白名单；必须覆盖每个 `metadata_facts.class`，不得含 T12 |
| `allowances.content_hash_change` | 是 | 常量 `never`：任何 profile 都不得允许内容 hash 变化 |
| `allowances.unknown_entries` / `unknown_facts` | 是 | 常量 `block`：未知条目/未知事实不得静默放行 |
| `coverage_policy` | 是 | manifest 必须 complete；缺读取器 → incomplete；缺必需条目 → rejected |
| `budget` | 是 | `max_entries` / `max_entry_bytes` / `max_total_bytes` |

**缺必检不得通过**：`required_auditors` 为空、器官版本不符或未执行，receipt 只能是
`incomplete`（读取器缺失）或 `rejected`（必需条目缺失），不得 `accepted`。

## 5. acceptance-receipt

### 5.1 三态与真值表

回执状态只有 `accepted` / `rejected` / `incomplete`；**没有 `final` 等发布态**。

| 条件 | 结论 |
|---|---|
| manifest complete ∧ 全部必需条目 `checked` ∧ 全部必需器官 `checked` ∧ `error_count=0` ∧ `blocking_count=0` ∧ 两个原因数组为空 | `accepted`（`exit_code=0`） |
| 必需条目缺失 / 必需条目 hash 不符 / 任一 `error` 缺陷 / 必需器官 failed | `rejected`（`exit_code=1`） |
| manifest incomplete / 读取器缺失 / 必需条目或器官未检 / 不支持区域 / 超限 | `incomplete`（`exit_code=1`） |

`accepted` 与 `incomplete` 不可并存；`accepted` 与 `error`/`blocking` 不可并存。
`result.blocking_reasons` 记 rejected 原因；`result.incomplete_reasons` 记 incomplete 原因。

### 5.2 覆盖矩阵与缺陷

- `coverage.required_entries[]`：`path` / `expected_sha256` / `observed_sha256` / `status`
  （`checked` / `missing` / `hash_mismatch` / `not_checked`）。
- `coverage.auditors[]`：`organ` / `version` / `required` / `status`
  （`checked` / `not_checked` / `missing_reader` / `failed` / `not_required`）/ `records`。
- `coverage.summary`：必需条目/器官的总数与已检数；`status` 与逐项一致。
- `findings[]`：稳定 `finding_id`（`<organ>:<rule_id>@<location>`）、规则、等级、
  `blocking`、位置（`path` / `entry_id` / `field` / `offset` 至少一项）与证据。
  `error` 必须 `blocking=true`；`warn` / `info` 不阻断。

### 5.3 双方对照

- `parties.sender` / `parties.receiver`：双方身份与工具版本，同一 delivery 两侧必须一致。
- `party`：本回执由哪一侧生成。
- `comparison.counterpart`：对侧回执的 `receipt_digest` 与状态。
- `comparison.agreement`：`same` / `different` / `not_compared`；
  `same` 要求两侧 `receipt_digest` 相等且无第一处分歧。
- `receipt_digest` 的计算范围固定为 `identity + coverage + findings + result` 的
  规范 JSON（键排序、紧凑分隔符、UTF-8、`ensure_ascii=false`）之 sha256；
  **不含** `party` 与 `comparison`，因此双方可在互不引用对方文件内容的情况下比对。

## 6. receipt-verify

| 块 | 字段 | 含义 |
|---|---|---|
| `verifier` | `party_id` / `tool` | 重验方身份 |
| `artifact` / `profile_ref` / `receipt_ref` | — | 被重读的工件、profile 与被对照回执 |
| `reread` | 读取前后 sha256、条目数、claims/recomputed manifest sha | 只读重读事实 |
| `recompute` | `performed=true`、`source=artifact+profile` | 语义重算 |
| `recompute.trusted_receipt_numbers` / `trusted_receipt_results` | **必须为 `false`** | 不得把回执数字/结论当输入 |
| `recompute.status` / `coverage_summary` / `finding_counts` | 重算结论 | 与回执声明对照 |
| `integrity` | `scope=artifact_and_inputs` | 只回答字节/输入摘要完整性，**不回答 correctness** |
| `comparison` | `match` / `mismatch` / `incomplete` / `invalid_input` / `contract_breach` | 对照结论 |
| `comparison.first_divergence` | 第一处分歧 | 必须是最小序号；`match` 时为 `null` |

**第一处分歧的确定性顺序**：

1. 整件 `identity.artifact.sha256`；
2. 必需条目按 `path` UTF-8 字节序逐项（`expected` / `observed` / `status`）；
3. 必需器官按 `organ` 字典序逐项；
4. findings 按 `(path, rule_id, finding_id)`；
5. `result` 计数与原因数组；
6. `identity.profile.sha256` / `identity.manifest.sha256`。

`integrity` 与 `recompute` **分开**：前者是字节与输入摘要，后者才是语义结论；
`integrity.scope=correctness` 是契约违约（schema 拒绝），不得把“哈希对上了”写成“内容正确”。

## 7. 聚合退出码

| 码 | 含义 | 触发 |
|---|---|---|
| 0 | 验收通过且无阻断 | `accepted`，全部必需项已检 |
| 1 | 交付不通过 | `rejected` / `incomplete` / 必需项未检 / verify mismatch |
| 2 | 输入不合法 | 工件不可读、profile/manifest 缺字段、JSON 非法 |
| 3 | 契约违约 | 状态/覆盖/退出码自相矛盾、无依据 error、schema 违约 |

该聚合口径**不改变**单器官 `byteproof check` 的 0/1/2/3 语义；单器官仍按
`docs/byteproof.md` §5 执行。

## 8. delivery_id 与文件名

- `delivery_id` 同时是四个文件的基名；字符集 `[A-Za-z0-9._-]`，长度 1–64，不得含冒号。
- 拒绝 Windows 保留设备名（任意大小写）：`CON` / `PRN` / `AUX` / `NUL` / `COM1`–`COM9` /
  `LPT1`–`LPT9`，以及「保留名 + 扩展名」形态（`CON.txt` / `LPT9.x`）。
- 不误伤：`CONTRACT-001` / `COM10` / `NULL_POINT` / `CONS` / `AUX2` / `A.B` 均合法。
- 根 `delivery_id` 及嵌套 `manifest_ref.delivery_id` / `profile_ref.delivery_id` /
  `receipt_ref.delivery_id` 使用同一 schema 定义，任一位置 `CON` 都被拒。
- 文件名只允许 `<delivery_id>.{manifest,profile,receipt,verify}.json`；
  暂存区 `.staging/` 下同名；禁止时间戳/序号/哈希命名，目录只允许四类后缀。

## 9. 失败暂存与恢复

1. 先写 `.staging/<delivery_id>.<kind>.json`；校验（schema + 语义 + 覆盖）通过后才发布。
2. 失败**不发布** `accepted` / `final`；`rejected` / `incomplete` 也是正式结论，
   但不得标成通过；半成品留在暂存区，不覆盖上一次最终回执。
3. 重跑不得复用旧回执：先删除/替换同名暂存文件，成功后再原子替换最终文件。
4. 修正输入（补读取器、补必需条目、修内容）后重跑即恢复；异常路径与恢复路径
   必须在 R2.1 测试中覆盖。
5. 逻辑 ID 与文件名分离：`delivery_id` 是逻辑 ID，也是文件名基名；不得把
   工件 sha、时间戳、序号拼进文件名。

## 10. 核心 / 可选 / 归档边界

26 个器官维持 6 / 9 / 11 三分，本阶段不删不退场：

- **核心 6**：`artifact-drift`、`config-drift`、`contract-drift`、`depcheck-live`、
  `merge-fidelity`、`version-audit`；
- **可选 9**：`cert-ledger`、`http-semantics`、`image-oracle`、`media-trace`、
  `media-type-check`、`mojibake-forensics`、`sqltrace`、`subset-audit`、`testdeck`；
- **归档 11**：`barcode-preflight`、`bookmark-doctor`、`browser-history-vault`、
  `chart-integrity`、`circuit-detective`、`crsscope`、`duplicate-docs`、
  `fund-quarter-report`、`subtitle-preflight`、`thesis-audit`、`timeseries-anomaly`。

可选器官只有在 profile 明确 `required_auditors` 时才进入验收分母；归档器官不进入
首期主链路。详见 [`r2-organ-boundaries.md`](r2-organ-boundaries.md)。

## 11. 不做什么

- 不修工件、不自动重打包“帮你通过”；
- 不做漏洞扫描、许可证法律意见或全格式安全审计；
- 不做运行时沙箱、动态行为追踪或进程监控；
- 不读取 Agent 会话过程做评价（那是 traceproof）；
- 不把“整件哈希相同”扩大成“所有语义均正确”；
- 不在读取器覆盖不全时出 `accepted`；
- `receipt verify` 未实现（R2.1b）：不得把单侧回执说成“双边复验完成”。

## 12. R2.1 / R2.2 待办（逐项状态）

| # | 待办 | R2.1a 状态 |
|---|---|---|
| 1 | 实现 `pack inspect`：真实 wheel 只读装载 + 条目事实 + RECORD 核对 | ✅ 已完成（wheel/zip；tar/tar.gz 读取器仍缺） |
| 2 | 实现 `pack accept`：profile → 必需条目/器官 → 允许差 → receipt | ✅ 已完成（`artifact-drift` 适配器；回执三态与摘要闭包） |
| 3 | 实现 `receipt verify`：第二侧重读重跑 + 第一处分歧 | ⛔ R2.1b |
| 4 | 核心 6 的输入适配器与 12 个负例对应的运行时校验 | 部分：`artifact-drift` 已接通；manifest/profile/receipt 负例已迁成产品测试；其余 5 个适配器未接 |
| 5 | 两个干净环境的重跑证明（R2.2 硬门） | ⛔ R2.2 |
| 6 | 失败暂存/恢复与异常路径测试（R2.1） | ✅ 已完成（`.staging` 保留 + 旧最终件不覆盖） |