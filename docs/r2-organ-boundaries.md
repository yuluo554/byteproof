# byteproof R2 · 器官边界（核心 6 / 可选 9；归档 11 已退场）

> R2.0 定义边界与输入适配缺口；**R2.3b 已按单批审计退场 11 个归档器官**。
> 活跃面 = **15 = 核心 6 + 可选 9**；历史记录（Stage 2 台账、历史审计、已裁决行、
> 5 个存量 waiver）不动。
>
> 契约见 [`r2-byteproof-contract.md`](r2-byteproof-contract.md)；真实样本见
> [`r2-artifact-gate.md`](r2-artifact-gate.md)。

## 1. 活跃面总表（15 = 6 + 9）

| 分类 | 数量 | 名单 |
|---|---:|---|
| 主体核心 | 6 | `artifact-drift`、`config-drift`、`contract-drift`、`depcheck-live`、`merge-fidelity`、`version-audit` |
| 可选扩展 | 9 | `cert-ledger`、`http-semantics`、`image-oracle`、`media-trace`、`media-type-check`、`mojibake-forensics`、`sqltrace`、`subset-audit`、`testdeck` |

- 可选 9 **不是**默认验收项：只有被 profile 的 `required_auditors` 明确调用时才进入
  验收分母；未启用时 receipt 记 `not_required`，**不得写成 accepted**。
- 可选器官不因归档 11 退场而被删除；“在 list 里”不等于“在验收里”。
- 归档 11 已于 R2.3b 从注册表、`src/`、`data/`、样例、现行文档与测试中退场，
  处置见 §4；其历史台账与 waiver 不删不改。

## 2. 核心 6 的真实输入形状与适配缺口

器官契约是 `evaluate(subject: Mapping, basis: Basis)`；**器官不读文件**。真实工件
（wheel/zip/tar）到器官输入之间必须有输入层/适配器。下表按当前实测文档盘点缺口，
不假定器官已经能读文件。

### 2.1 `artifact-drift`

| 项 | 现状 |
|---|---|
| 现有输入 | `left` / `right`：已装载的 `entries[]`（`path` / `kind` / `index` / `data` / `facts`）+ `params.budget` |
| 不做什么 | 归档装载、facts 抽取、ELF/PE/Mach-O 节解析（`docs/artifact-drift.md` §1） |
| 真实 wheel 缺口 | ① zip 读取与条目枚举；② 每条目原始字节 → `data`（本项目用 base64 保真）；③ facts 抽取；④ **只传器官已分类的 fact 键**：实测把 `zip.crc32` / `zip.compress_size` / `zip.compress_type` / `zip.flag_bits` 原样传入会生成第二条 `drift-t12@<path>`，触发账本 id 冲突 → `ContractError` 退出码 3。适配层必须过滤，或在 R2.1 扩展器官 fact 分类。 |
| 本阶段实测 | 见 `r2-artifact-gate.md` §4：真实 wheel 258 条目，篡改 1 字节 → `drift-t12` error、残留 1 字节、rc1；仅 mtime 噪声 + `budget=["T1"]` → 1 warn + 1 info、rc0。 |

### 2.2 `config-drift`

| 项 | 现状 |
|---|---|
| 现有输入 | 已结构对齐的差异条目 `entries[]`（`path` / `kind` / `left` / `right` / `reason`）+ `params.fail_on` / `allow_indeterminate` |
| 不做什么 | YAML/TOML 解析、结构无关比较、默认值 profile 双侧施加（`docs/config-drift.md` §1） |
| 真实工件缺口 | ① 从 wheel/tar 里识别配置文件并解析；② 生成 changed/added/removed/cosmetic/indeterminate 条目；③ 值族归一（quantity/duration/decimal/bool/null/unknown）；④ 双侧 profile 施加。 |
| 本阶段未接 | 所选真实 wheel 不含 k8s/TOML 配置对，未构造合成“真实”配置差异；R2.1 选真实交付包时再接。 |

### 2.3 `contract-drift`

| 项 | 现状 |
|---|---|
| 现有输入 | 已对齐的契约差异事实 `differences[]`（`kind` / `format` / `stable_path` / `direction` / `detail` / `old` / `new` …）+ `params.policy` / `deploy_order` / `history` |
| 不做什么 | Avro / Protobuf / JSON Schema 解析、IR 归一、逐字段 diff（`docs/contract-drift.md` §1） |
| 真实工件缺口 | ① 从工件抽取 schema 文件；② 三格式解析与 IR；③ 逐字段 diff；④ 政策/部署顺序选择。真实 wheel 只有 Python 元数据，没有可审 schema 对。 |
| 本阶段未接 | 不把 `pyproject.toml` 冒充契约 schema；R2.1 需选带 schema 的真实交付包。 |

### 2.4 `depcheck-live`

| 项 | 现状 |
|---|---|
| 现有输入 | `project.declared_deps` / `deps{name:{installed_version,type,exports,files}}` / `sources[{file,text}]` / `baselines` / `input_gaps` |
| 不做什么 | 目录遍历、`package.json` 读取、源码文件读取、环境变量/时钟（`docs/depcheck-live.md` §1） |
| 真实工件缺口 | ① `node_modules` 树遍历与 `package.json` 读取；② 每文件最近 `package.json` 的 `type` 判定；③ 工程源码收集与扩展名过滤；④ 基线快照读取。真实 wheel 是 Python 包，没有 npm 依赖面。 |
| 本阶段未接 | 不伪造 npm 输入；R2.1/R2.2 按真实交付包类型启用。 |

### 2.5 `merge-fidelity`

| 项 | 现状 |
|---|---|
| 现有输入 | `mode=fidelity/parity/ledger` + `as_of` + 预抽取的 merge/blob/patch-id/apply 事实 |
| 不做什么 | `rev-list` / `merge-tree` / `git patch-id` / worktree `apply --check` 等 git 子进程面（输入层） |
| 真实工件缺口 | ① git 子进程执行与产物解析；② worktree 临时代码树与 apply 检查；③ patch-id 绑定。真实 wheel 不携带 git 历史。 |
| 边界 | 只判 merge 树/内容保真，**不越界成 Agent 会话过程取证**（traceproof）。 |

### 2.6 `version-audit`

| 项 | 现状 |
|---|---|
| 现有输入 | `mode` + `manifest{deps,overrides,resolutions}` + `lock{lockfile_version,packages[],root_*}` IR |
| 不做什么 | `package.json` / `package-lock.json` 文件读取、v1/v2/v3 → IR 解析（`docs/version-audit.md` §1） |
| 真实工件缺口 | ① 从工件抽取 npm 清单/锁文件；② 锁版本结构 → `packages[]` IR；③ 根条目声明映射。真实 wheel 是 Python 包，无 npm 锁。 |
| 本阶段未接 | 不手工编造“真实”锁文件；R2.1 按交付包类型启用。 |

## 3. 可选 9 的启用规则

| 器官 | 何时进入 profile | 边界 |
|---|---|---|
| `cert-ledger` | 交付包含证书/密钥材料，需去重、过期、强度、权限、孤儿判定 | 不做 CA/法律合规意见 |
| `http-semantics` | 交付包含 HTTP 抓包/响应样本，需 CORS/重定向/缓存语义 | 不做运行时渗透 |
| `image-oracle` | 交付包含图像呈现链，需方向/ICC/容器/消费者矩阵 | 不做视觉审美判断 |
| `media-trace` | 交付包含 MP4 时间轴，需结构/编辑表/priming | 不做播放器兼容性实测 |
| `media-type-check` | 交付包含 MIME/传输样本，需头宽/编码/容器/归属一致性 | 不做邮件网关实测 |
| `mojibake-forensics` | 交付包含文本字节样本，需有界候选与每步字节证明 | 不做全文翻译/语义修复 |
| `sqltrace` | 交付包含 SQL 工件，需值/控制双通道与 lineage diff | 不做数据库连接/执行 |
| `subset-audit` | 交付包含字体子集产物，需覆盖/GSUB/GPOS/name 判定 | 不做字体授权法律意见 |
| `testdeck` | 交付包含 JUnit/测试历史，需原因码/分型/回归/失败树 | 不做 CI 平台操控 |

启用条件：profile 明示 `organ` + `version` + `input_adapter` + `required_checks`；
未启用的可选器官在 receipt 中为 `not_required`，不计入必需覆盖，**不得记为 accepted**。

## 4. 归档 11 的退场处置（R2.3b）

| 器官 | 为何不进入首期工件验收 |
|---|---|
| `barcode-preflight` | 印前条码质检，非软件交付验收 |
| `bookmark-doctor` | 个人收藏夹档案 |
| `browser-history-vault` | 个人浏览历史档案 |
| `chart-integrity` | 图表反误导质检 |
| `circuit-detective` | 黑盒电路仿真 |
| `crsscope` | 空间参考坐标系审计 |
| `duplicate-docs` | 文档同源重复质检 |
| `fund-quarter-report` | 基金季报内容质检 |
| `subtitle-preflight` | 字幕时序/可读性质检 |
| `thesis-audit` | 论文格式/引用审计 |
| `timeseries-anomaly` | 时序异常检测 |

R2.3b 已把这 11 个器官从活跃面退场：移出 `BUILTIN_MODULES`，删除器官子包、
`src/byteproof/data/<slug>.*`、器官专属样例、`docs/<slug>.md` 与对应测试；
`byteproof list` 现为 15。

**不动的历史面**：Stage 2 台账、历史审计、已裁决行与 5 个存量 waiver
（其中包含 `duplicate-docs` / `timeseries-anomaly`）原样保留；不重写
`criterion-verdicts` 数字。退场只表示不再参与活跃验收，不表示历史缺陷被平反。

## 5. 六条硬规则

1. **只读**：任何适配器/读取器不得改写输入工件；manifest 记录读取前后 sha256。
2. **不读环境**：器官不读文件、不联网、不读时钟、不读环境变量；适配器负责把环境事实
   转成显式输入（如 `as_of`）。
3. **无依据不下 error**：缺陷必须挂 `rule_id` + `rule_version`；缺版本降级为 `info`。
4. **覆盖不全不出 accepted**：读取器缺失、未读区域、未知压缩/加密、超限、
   RECORD 不符 → `incomplete`，不得用空结果冒充通过。
5. **profile 决定政策**：必需条目/器官、允许差、budget 只在 profile；器官不自行决定接收。
6. **边界不越界**：`artifact-drift` 判字节/容器差异，`merge-fidelity` 判 merge 树保真，
   都不做会话过程取证；任何器官都不做漏洞扫描或法律意见。

## 6. 重合与去重

- 一个缺陷只归一个器官的一条规则；跨器官若命中同一位置，receipt 的 `finding_id`
  前缀器官名，保证稳定且不静默合并。
- `artifact-drift` 的 T1–T11 是“容器/构建噪声”类别，T12 是内容残留；profile 的
  `allowances.budget` 只能放 T1–T11，T12 永不允许。
- `merge-fidelity` 与 `artifact-drift` 都可能看 blob 字节，但前者输入是 git 合并事实，
  后者输入是两侧工件条目；不互相替代，也不共享接收结论。
- 可选器官与核心器官在 receipt 中同表并列，但只有 profile 标记 `required=true` 的
  进入“缺必检不得通过”的分母。