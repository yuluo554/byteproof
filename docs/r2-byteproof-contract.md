# byteproof R2 · 双边工件验收契约

> **状态：R2.1a 单包验收 MVP + R2.1b 第二侧重验（`receipt verify`）+ R2.1c 第二器官真实适配
> （`config-drift` 单包配置对）+ R2.2a 独立 CI 双环境回执复验（含 rejected 口径）已实现。**
> `pack inspect` / `pack accept` 是可运行的产品命令（真实 wheel/zip 只读装载 +
> 单侧 acceptance-receipt），`receipt verify` 从真实工件 + profile 重读重跑、对照被核
> 回执并给出第一处分歧；R2.2a 把「同一份 wheel 在两个独立 CI runner 上各自出回执、
> 再在第三环境对照」变成可跑红的 workflow。四份 JSON Schema 在此前锁死形状，
> R2.1c / R2.2a **均未改**任何 schema。
>
> 唯一产品亮点：**交付双方用同一份验收约定，各自离线生成同一张验收回执；争议定位到
> 工件条目、字段或字节。** 不是泛化“缺陷账本”，也不是以预解析 JSON 冒充真实工件读取。
>
> 真实样本与实测见 [`r2-artifact-gate.md`](r2-artifact-gate.md)；双环境 workflow 与
> 对照口径见 [`r2-second-env.md`](r2-second-env.md)；器官边界见
> [`r2-organ-boundaries.md`](r2-organ-boundaries.md)。

## 0. 本批范围（R2.2a / R2.2b）

| 项 | 状态 |
|---|---|
| `pack inspect` | ✅ 实现（R2.1a）：`zipfile` 只读装载 wheel/zip、条目原始字节 sha256、容器事实、RECORD 核对、覆盖三态 |
| `pack accept` | ✅ 实现（R2.1a）：profile 必需条目/器官、`artifact-drift` 真实衔接、receipt 三态 + `receipt_digest` |
| `receipt verify` | ✅ 实现（R2.1b）：两次只读重读 → 重建 manifest → 重跑 profile 必需器官 → 与被核回执逐槽对照 → 第一处分歧 |
| `receipt verify` 的对照范围 | `identity + coverage + findings + result`（与 `receipt_digest` 同范围）；**不看** `party` / `parties` / `comparison` |
| `receipt verify` 的落盘 | match / mismatch / incomplete 发布 `<delivery_id>.verify.json`；invalid_input / contract_breach 只留 `.staging/` |
| 核心 6 适配 | 已接通 **2 个**：`artifact-drift`（真实 wheel/zip 容器事实）、`config-drift`（单包配置对，R2.1c）；其余 4 个若被 profile 必需 → `incomplete`（`missing_reader`） |
| `config-drift` 的工件口径 | **单包内配置对**：同一工件的 `config/old.json` 与 `config/new.json` 两份配置快照做结构化 diff。**不是**两份独立交付物的对照，不新增 `--baseline`，也不声称“双边/双交付复验完成” |
| `config-drift` 的输入形状 | 器官仍只吃 `{entries, params}`；`params` 恒为 `{}`（不引入 profile 新字段），值族归一/分类/gate 全由器官判定 |
| tar / tar.gz | ⛔ 未做（R2.1d+）：读取器只支持 wheel/zip；`pack inspect` 对 tar/tar.gz 是**输入不合法 rc2**。accept 侧的 `reader_missing → incomplete` 分支需要该容器的 manifest，CLI 产不出（R2.2b 已如实钉住，不冒充 incomplete） |
| 第二干净环境 | ✅ **R2.2a**：`r2-double-env.yml` 的 build 只构建一次 wheel，ubuntu/windows 两个独立 runner 各出 sender+receiver 回执并各自 verify，第三 runner 逐槽对照；口径见 §6.2 与 [`r2-second-env.md`](r2-second-env.md) |
| 允许噪声 / 真实差异 / 读取器缺口 | ✅ **R2.2b**：`tools/r2_double_env.py` 的 `noise` / `diff` / `gaps` 三模式 + `negatives` matrix job（ubuntu/windows 两条独立 runner，同一份字节、不重建）。噪声用 `--baseline` 表达（§6.3 边界）；真实差异按 profile 必需条目 1 字节 → rejected + 可复验；缺口负控任何 accepted 即红 |
| rejected 回执的 verify 口径 | ✅ **R2.2a**：`match` + rc0 只表示“被核回执被准确复现”，**不表示**工件 accepted；见 §6.2 |
| `--baseline` 回执的 verify 口径 | ✅ **R2.2b（边界）**：verify 不接 baseline，此类回执必 `mismatch`；验收结论以 `pack accept` 为准；见 §6.3 |
| 四份 schema | 未改（R2.1c / R2.2a / R2.2b 同样未改）；rejected 与 baseline 边界只用文档 + 测试表达，不新增字段 |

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
- R2.1a 实现前两条（`pack inspect` / `pack accept`），R2.1b 实现第三条
  （`receipt verify`）；实测命令、适配层事实过滤与边界见
  [`r2-artifact-gate.md`](r2-artifact-gate.md) §10 / §11。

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

**`reader.version` 是 Python 补丁版本，且在哈希覆盖内**（R2.2a-fix1 实测口径）：
`reader_identity` 用 `"%d.%d.%d" % sys.version_info[:3]`，所以它记录的是**生成方运行时**的
Python 补丁版本，并且随 manifest 摘要进入 `receipt.identity.manifest.sha256` 与
`receipt_digest`；`receipt verify` 又从自己的运行时重算该字段再做摘要对照。因此
**两个环境的补丁版本不同时，同一份 wheel 也会得到不同 manifest 摘要 → `comparison=mismatch`**，
这是契约的既有行为、不是抖动。跨环境互验必须让验证方与出证方跑同一个补丁版本
（`r2-double-env.yml` 因此把四个 job 钉成 `3.12.10`）；要取消这个前提得改
`reader_identity` 的口径或 verify 的对照范围，属 R2.2b。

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

### 6.1 重验怎么算（R2.1b 实现口径）

```text
receipt verify --artifact <path> --manifest <path> --profile <path> --receipt <path> --out <dir>
```

1. **不信任回执**：被核回执只当对照对象；`recompute.trusted_receipt_numbers` /
   `trusted_receipt_results` 恒为 `false`，两个值都不参与重算。
2. **两次只读重读**（各用各的上限，both 过只读门）：
   * 用被核 manifest **自己声明的** `coverage.limits` 重读 → 重建 manifest 身份；
   * 用 profile 的 `budget` 重读 → 与 `pack accept` 同一重跑口径。
3. **重建 manifest**：条目 hash、容器事实、覆盖、读取器事实全部从字节重算，只继承
   `delivery_id` 与 `derived_from`（来源标签没有字节可复原，属声明不属工件事实）。
4. **重跑**：以重建 manifest + profile 走 `pack accept` 的同一纯函数（`accept_core`），
   并复用第 2 步的重读事实，因此 `recompute` 的每个数字都来自本轮字节。
5. **对照**：按 §6 的确定性顺序逐槽比较，`sequence` 是槽位序号（从 0 起），
   `first_divergence` 取最小序号，`mismatch_count` 是不等槽位总数。

具体槽位（每一格是一个 `sequence`）：

| 轴 | 槽位 |
|---|---|
| ① artifact | `identity.artifact.sha256`、`filename`、`format`、`size_bytes` |
| ② 必需条目 | 每个 path（UTF-8 字节序）：`expected_sha256`、`observed_sha256`、`status`；某侧缺行则整行一格 |
| ③ 必需器官 | 每个 organ（字典序）：`status`、`records`、`version`；再比 `coverage.manifest_status` 与 `summary` 五项 |
| ④ findings | 两侧各按 `(location.path, rule_id, finding_id)` 排序后逐项比；命中后再定位首个不同字段 |
| ⑤ result | `error_count` / `warn_count` / `info_count` / `blocking_count`、`blocking_reasons` / `incomplete_reasons`、回执 `status` |
| ⑥ 输入摘要 | `identity.profile.sha256`、`identity.manifest.sha256`、`reread.recomputed_manifest_sha256` |
| ⑦ 回执摘要 | 被核回执自身 `receipt_digest` 是否自洽、是否等于重算回执的摘要 |

**对照范围**恒为 `identity + coverage + findings + result`（即 `receipt_digest` 的范围），
所以 `party` / `parties` / `comparison` 任何改动都不判 mismatch。`identity.artifact.filename`
属 identity：换文件名（即使字节相同）是身份变化，会在 ① 的第二个槽位暴露。

**裁量口径**：

- 被核回执结构/状态闭包违约（缺字段、enum 越界、`accepted` 带 incomplete、只改计数不加
  缺陷…）→ `contract_breach`（rc3），不发布 verify；
- 被核回执**自洽**但结论与重算不同（伪造得很像）→ `mismatch`（rc1），第一处分歧定位；
- `receipt_digest` 与自身内容不符但内容本身合法 → 仍按 `mismatch` 处理，定位在 ⑦
  （回执文件的摘要闭包也是要核的事实，不因为一次编辑就放弃对照）；
- 重算本身 incomplete（缺读取器/覆盖不全/超预算）→ `comparison.status=incomplete`（rc1），
  即使被核回执也声明 incomplete 且逐槽一致，也**不得**记成 `match`（0 只留给通过）。

### 6.2 rejected 回执的口径（R2.2a 明确）

R2.1b 起就有这种情况：**被核回执本身是 `rejected`，而 `receipt verify` 给出
`comparison.status=match` + rc0**。它容易被误读成“验收通过”，因为 verify 的 0 与§7 的
0 长得一样。R2.2a 把口径钉死：

| 字段 | 一张“准确复现的 rejected 回执” | 回答的问题 |
|---|---|---|
| `comparison.status` | `match` | 被核回执是不是从**这份字节 + 这份 profile** 算出来的 |
| `verify.exit_code` | `0` | 同上（0 只对“复现成功”负责） |
| `recompute.status` | `rejected` | 重算自己怎么判这个工件 |
| `receipt_ref.status` | `rejected` | 被核回执声明的是什么 |
| `recompute.coverage_summary` / `finding_counts` | 与被核回执逐项相等 | 复现的粒度 |

三条硬结论：

1. **`match` / rc0 只表示“被核回执被准确复现”，不表示工件 accepted。**
   verify 的 0 属于§7 的“对照成立”，不属于“验收通过”；两个 0 不同源，不得互相替代。
2. **收货结论只看 `receipt.result.status` 与 `verify.recompute.status`**。二者为
   `rejected` 时，无论 `comparison.status` 是什么，工件都没过。
3. **`accepted` 与 `match` 是正交的**：`accepted` + `match` 才是“双方按同一 profile 都放行
   且回执可复现”；`rejected` + `match` 是“双方都判不通过且这张回执可复现”；
   `rejected` + `mismatch` 才是“回执与重算不一致”。

本口径**不新增字段、不改四份 schema**：verify JSON 的顶层是
`additionalProperties=false` 且没有 `notes` 槽，能承载说明的位置不存在，所以口径落在
**文档 + 测试**上（`tests/test_r2_double_env.py::test_caveat_locks_rejected_but_reproduced`
与 `::test_receipt_verify_never_reports_rejected_as_accepted`）。要把它写进 JSON 就必须先
改 schema，那属于“放宽/改形状”，不在 R2.2a 的授权内。

### 6.3 `--baseline` 回执不可复现（R2.2b 明确）

`receipt verify` 的语义输入恒为 **artifact + profile**（§6.1）；命令**没有**
`--baseline`。因此一条用 `pack accept --baseline <另一份工件>` 生成的**允许噪声**回执
（例如 mtime +1h、`budget=["T1"]`）重验时，重算侧看不到 baseline，T1 归因消失：

| 槽 | 实测（R2.2b，真实 wheel 265 条目） |
|---|---|
| `comparison.status` | `mismatch`（recompute 的 auditor.records 与 warn 计数不同） |
| `recompute.status` | `accepted` |
| `recompute.finding_counts.warn` | `0`（回执侧 `265`） |
| 收货结论 | 以 `pack accept` 的三态为准；**不得**把这种 mismatch 写成“回执被篡改” |

要让 baseline 回执也 `verify match`，必须给 verify 接 `--baseline`（产品改动 + 契约变更），
不在 R2.2b 授权内。harness 把它记成 `boundaries.baseline_receipt_verify`
（`noise/summary.json`），并由 `t1_baseline_verify_is_documented_mismatch` 反向锁定
（必须是 mismatch，且重算必须 accepted、warn 必须 0）。

## 7. 聚合退出码

| 码 | 含义 | 触发 |
|---|---|---|
| 0 | 验收通过且无阻断 | `accepted`，全部必需项已检 |
| 1 | 交付不通过 | `rejected` / `incomplete` / 必需项未检 / verify mismatch |
| 2 | 输入不合法 | 工件不可读、profile/manifest 缺字段、JSON 非法 |
| 3 | 契约违约 | 状态/覆盖/退出码自相矛盾、无依据 error、schema 违约 |

`receipt verify` 的 **0 只对应 `comparison=match`**（§6.2，`COMPARISON_EXIT`）：它表示
“被核回执被准确复现”，**不**表示工件 accepted。一条 `rejected` 回执被准确复现时，
verify 给 rc0，而回执的 `result.status` 与 verify 的 `recompute.status` 仍是 `rejected`
—— 收货结论看后两者，不看这个 0。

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
6. `receipt verify` 的发布面：`match` / `mismatch` / `incomplete` 是正式结论，可发布
   `<delivery_id>.verify.json`；`invalid_input`（rc2）/ `contract_breach`（rc3）不是结论，
   只把带 `staged_only=true` 的诊断片段留在 `.staging/<delivery_id>.verify.json`，
   **不覆盖**上一次最终件。诊断片段不是契约对象，不得被当成 verify 结果引用。

## 10. 核心 / 可选 / 归档边界

R2.0–R2.2 期间 26 个器官维持 6 / 9 / 11 三分；R2.3b 已退场归档 11，
活跃面 15（核心 6 + 可选 9）：

- **核心 6**：`artifact-drift`、`config-drift`、`contract-drift`、`depcheck-live`、
  `merge-fidelity`、`version-audit`；
- **可选 9**：`cert-ledger`、`http-semantics`、`image-oracle`、`media-trace`、
  `media-type-check`、`mojibake-forensics`、`sqltrace`、`subset-audit`、`testdeck`；
- **归档 11**：`barcode-preflight`、`bookmark-doctor`、`browser-history-vault`、
  `chart-integrity`、`circuit-detective`、`crsscope`、`duplicate-docs`、
  `fund-quarter-report`、`subtitle-preflight`、`thesis-audit`、`timeseries-anomaly`。

可选器官只有在 profile 明确 `required_auditors` 时才进入验收分母（未启用时 receipt 记
`not_required`，不得写成 accepted）；归档器官已于 R2.3b 退场，不进入首期主链路。
详见 [`r2-organ-boundaries.md`](r2-organ-boundaries.md)。

## 11. 不做什么

- 不修工件、不自动重打包“帮你通过”；
- 不做漏洞扫描、许可证法律意见或全格式安全审计；
- 不做运行时沙箱、动态行为追踪或进程监控；
- 不读取 Agent 会话过程做评价（那是 traceproof）；
- 不把“整件哈希相同”扩大成“所有语义均正确”；
- 不在读取器覆盖不全时出 `accepted`；
- 不把 `receipt verify` 的 `match` 说成“双边复验完成/第二干净环境/安全已证明”：
  **同机**的 verify 只是同机第二侧按同一份 profile 重读重跑的对照结论；
  `match` 也不等于工件 accepted（§6.2）。第二干净环境只由
  [`r2-double-env.yml`](../.github/workflows/r2-double-env.yml) 的两个独立 runner 证明
  （R2.2a，见 [`r2-second-env.md`](r2-second-env.md)），且它仍不是安全结论；
- 不把单包配置对（`config/old.json` vs `config/new.json`）说成“两份独立交付物的双边对照”：
  同一份工件里的两份快照只回答“这个配置变更包里的差异属于哪类影响、是否阻断”。

## 12. R2.1 / R2.2 待办（逐项状态）

| # | 待办 | 状态 |
|---|---|---|
| 1 | 实现 `pack inspect`：真实 wheel 只读装载 + 条目事实 + RECORD 核对 | ✅ 已完成（wheel/zip；tar/tar.gz 读取器仍缺） |
| 2 | 实现 `pack accept`：profile → 必需条目/器官 → 允许差 → receipt | ✅ 已完成（`artifact-drift` 适配器；回执三态与摘要闭包） |
| 3 | 实现 `receipt verify`：第二侧重读重跑 + 第一处分歧 | ✅ 已完成（R2.1b；两次重读、重建 manifest、七轴槽位、五态对照） |
| 4 | 核心 6 的输入适配器与 12 个负例对应的运行时校验 | 部分：`artifact-drift` + `config-drift`（单包配置对）已接通（R2.1c）；其余 4 个适配器未接（R2.1d+） |
| 4b | `config-drift` 真实适配：单包 `config/old.json` / `config/new.json` + 值族标注 + 结构化 diff | ✅ 已完成（R2.1c；`config-drift.json-pair/1`；不改器官判定、不改四份 schema） |
| 5 | 两个干净环境的重跑证明（R2.2 硬门） | ✅ **R2.2a**：build 一次 wheel → ubuntu/windows 两个独立 runner 各出 sender+receiver 回执并各自 verify → 第三 runner 逐槽对照（[`r2-second-env.md`](r2-second-env.md)） |
| 5b | rejected 回执的 verify 口径（`match` ≠ accepted） | ✅ 已完成（R2.2a；§6.2 + `tests/test_r2_double_env.py`；不改 schema） |
| 5c | 允许噪声不误报 / 真实差异不漏 / 读取器缺口不 accepted | ✅ **R2.2b**：`noise` / `diff` / `gaps` + `negatives` matrix（§6.3 边界；实测见 `r2-artifact-gate.md` §14） |
| 6 | 失败暂存/恢复与异常路径测试（R2.1） | ✅ 已完成（`.staging` 保留 + 旧最终件不覆盖；verify 的 invalid/breach 只留 staging） |
| 7 | tar / tar.gz 读取器 | ⛔ 未做（R2.2b 已把口径钉住：inspect rc2，accept 的 incomplete 分支不可达；不冒充） |
| 8 | `receipt verify --baseline`（让 baseline 回执可复验） | ⛔ 未授权（需产品改动 + 契约变更；R2.2b 只登记边界 §6.3） |
| 9 | 其余核心器官的真实工件适配 | ⛔ 未做（`artifact-drift` / `config-drift` 之外全部 `missing_reader`） |