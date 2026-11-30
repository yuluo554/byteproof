# byteproof · 内核契约（Stage 1）

> 本页是**内核**（`src/byteproof/core/` 与 `src/byteproof/cli.py`）的唯一说明处。
> 每个器官另有一页 `docs/<slug>.md`（输入 / 规则 / 输出示例），内核页不复述它们。
> 契约字段、退出码、目录形状与 `clauseproof` / `speccalc` / `traceproof` 共用一份
> `SKELETON-SPEC`；本页只写 **byteproof 自己的那一列**（缺陷账本 + 规则登记）。

## 1. 这个产品回答什么

给定一个工件（字节流、配置、依赖清单、归档……）和一份带版本的规则包，
输出**缺陷账本**：每条结论 = 一个位置 + 一条规则依据 + 一个等级。

它不做的事：不带自己的 CLI、不读时钟、不联网、不修改输入工件。
器官（auditor）只声明规则怎么判，不决定怎么打印。

## 2. 唯一入口

```text
byteproof list                          # 列出器官（slug / 版本 / 摘要）
byteproof check <slug> --input <file>   # 跑一个器官
byteproof check <slug> --input -        # stdin
byteproof pack inspect --artifact <path> --delivery-id <id> --out <dir> [...]
byteproof pack accept  --artifact <path> --manifest <path> --profile <path> --out <dir> [...]
byteproof receipt verify --artifact <path> --manifest <path> --profile <path> --receipt <path> --out <dir> [...]
byteproof --version
```

`pack` / `receipt` 是 R2 双边验收（真实工件只读装载 + 单侧回执 + 第二侧重验），不是器官：
它们复用同一个 `byteproof` 入口与同一组 0/1/2/3 退出码，但不进器官注册表、
不出现在 `byteproof list`。命令细节、五态对照与第一处分歧顺序见
[`r2-byteproof-contract.md`](r2-byteproof-contract.md) §6；实测见
[`r2-artifact-gate.md`](r2-artifact-gate.md) §11。

`receipt verify`（R2.1b）的边界：

- 只以**真实工件字节 + profile** 重算；`recompute.trusted_receipt_numbers` /
  `trusted_receipt_results` 恒为 `false`，被核回执只当对照对象；
- 必需器官只有 `artifact-drift` / `config-drift` 接通；其余核心若为 profile 必需 →
  `incomplete`（`missing_reader`）；
- 读取器只有 wheel/zip；tar/tar.gz 与不可读容器 → 输入不合法（rc2），不是"第二侧已验"；
- 带 `--baseline` 的回执（版本间差异归因）**不可**由 `receipt verify` 复现：verify 不接
  `--baseline`，会给出 `mismatch`——这是 [`r2-byteproof-contract.md`](r2-byteproof-contract.md)
  §6.3 已登记的边界，不冒充 `match`；
- 两个独立 CI runner（ubuntu-24.04 / windows-latest）上的 clean 正例、允许噪声、
  真实差异与读取器缺口负控见 [`r2-second-env.md`](r2-second-env.md) 与
  [`r2-artifact-gate.md`](r2-artifact-gate.md) §13/§14；R2.2a/R2.2b 只证明
  「离开本机仍一致 / 负控不静默放行」，仍不是供应链或安全结论；
- `integrity.scope` 恒为 `artifact_and_inputs`，不回答 correctness。

器官签名固定：

```python
evaluate(subject: Mapping, basis: Basis) -> Iterable[Record]
```

- `subject`：输入 JSON 对象（器官在自己的 `input_fields` 里声明必填键）；
- `basis`：规则包（`Basis`），器官只能通过 `basis.ref(rule_id)` 取依据。

## 3. 缺陷账本（本产品的 record 类型）

| 字段 | 含义 |
|---|---|
| `id` | 稳定键：`<rule_id>@<path>`，同一缺陷重复跑得到同一个 id |
| `verdict` | `error` / `warn` / `info` |
| `message` | 人读结论；降级时必须写明缺失项 |
| `basis_ref` | `{rule_id, rule_version, source, quote}`；无依据为 `null` |
| `path` | 缺陷在工件里的位置（文件路径 / JSON 指针 / 偏移区间） |
| `evidence` | 机器可读证据（命中片段、期望值、实际值……） |

`error` 是唯一阻断级；`warn` / `info` 只记录。

## 4. 三条内核约束（违反即退出码 3）

1. **无依据不下 `error`**：`error` 且 `basis_ref` 为空 → `ContractError`（不是警告）。
2. **依据缺版本就降级**：`rule_version` 为空 → 结论降级为 `info`，`message` 追加
   「依据缺版本……」；规则包自身缺版本 → 直接契约违约。
3. **输出确定性**：`--json` 无时间戳、无绝对路径、字段顺序固定；同一输入两次运行字节一致。

## 5. 退出码

| 码 | 含义 | 本产品的触发点 |
|---|---|---|
| 0 | 无阻断性结论 | 全部 `warn` / `info`（含全 `info` 降级） |
| 1 | 存在阻断性结论 | 至少一条 `error` |
| 2 | 输入不合法 | 输入文件缺失/非法 JSON/缺 `input_fields` 声明键/器官参数键未知 |
| 3 | 契约违约 | 无依据下 `error`、规则包版本缺失、规则缺失（`RuleMissing`）、器官不存在 |

`pack inspect` / `pack accept` 沿用同一组码，但按 R2 契约聚合：`0` 验收通过
（inspect 则要求 manifest `coverage=complete`）；`1` `rejected` / `incomplete` /
必需项未检；`2` 工件不可读、JSON 非法、manifest/profile 缺字段；`3` 状态/覆盖/身份
自相矛盾、schema 硬约束违约（如 `delivery_id=CON`）、`receipt_digest` 不自洽。
该聚合口径**不改变**单器官 `check` 的语义。

> **与 clauseproof 的一处口径差**：clauseproof 当前把「条文库缺该条款」归到退出码 2
> （输入问题），本产品按 `SKELETON-SPEC` §5 把「规则包缺失」归到 3。待 clauseproof
> 器官迁移时一并对齐，届时本注记删除。

**规则包从哪来**（迁入第一个器官时定下，后续器官同一条）：

1. `--basis <file>` 给了就用它，**只用**它；
2. 没给就找随包分发的 `byteproof/data/<slug>.basis.json`（器官自己的规则包）；
3. 两者都没有才是空规则包 —— 此时器官调 `basis.ref` 会抛 `RuleMissing`（退出码 3）。

这条解析放在 CLI 而不是器官里：器官不读文件是契约，而 §2 把
`<product> check <slug> --input <file>` 定成唯一调用形态（它没有 `--basis`），
所以"不带额外参数也该能审"必须由宿主保证。

## 6. 加一个器官

```text
src/byteproof/auditors/<slug>/__init__.py   # register(Pack(slug=..., version=..., summary=...,
                                            #              input_fields=(...), evaluate=...))
src/byteproof/auditors/__init__.py          # 把模块名加进 BUILTIN_MODULES（显式清单）
tests/test_<slug>.py                        # 该器官的无损测试
docs/<slug>.md                              # 输入 / 规则 / 输出示例
src/byteproof/data/<slug>.basis.json        # 规则包（rule_id + 依据文本 + 版本）
src/byteproof/data/<slug>.thresholds.json   # 阈值/等级台账（与运行期常量逐项相等）
```

**显式清单而不是扫描**：扫描式加载会把「器官忘了登记」变成静默空跑。
**规则包必须随包分发**：`pip wheel` 后包里 `data/` 为空就等于"装上了但审不了"。

## 7. 示例（已迁入 13 个器官）

```console
$ byteproof list
artifact-drift                   1          构建产物差异账本：结构对齐 + T1–T12 归因 + 残留字节 + 最小原因集
barcode-preflight                1          条码印前账本：GS1 校验/语义 + 符号可行性 + 静区/放大率/DPI/条高/颜色 + 阈值三态
bookmark-doctor                  1          收藏夹体检账本：三态失效判定（规则优先+保守冲突+锚点硬门）+ URL 规范化去重 + 未访问画像分档
browser-history-vault            1          浏览器历史档案账本：隐私门禁（私密排除/敏感打码）+ 会话切分 + 覆盖缺口 + 遗忘宝藏四条件 + 主题聚类 + 字 n-gram 检索
cert-ledger                      1          证书台账缺陷账本：去重配对 + 过期/强度/权限/孤儿/重复 + 容器信号 + 基线差异
chart-integrity                  1          图表工件缺陷账本：九条反误导规则 + 逐值溯源 + 样本量门禁 + 误差棒来源
circuit-detective                1          黑盒电路账本：三值 unit-delay 仿真 + NOT/AND/OR 精确 DP 最少门求解 + 种子确定性关卡 + 全表比对判定 + CRC16 回放短码
crsscope                        1          空间参考账本：声明-内容一致性五项 + GCJ-02/BD-09 假设评分与三段残差 + 跨实现差分 + RFC 7946 结构七项 + 瓦片轴序五项
config-drift                     1          配置差异账本：值族归一 + 六类影响分类 + semver 子类 + gate 门禁
contract-drift                   1          契约差异账本：R1–R7 规则 + 三值 severity + 七档 policy + 四态 blast_radius
duplicate-docs                   1          文档工件缺陷账本：正文归一化后按精确 Jaccard 判同源重复
fund-quarter-report              1          基金季报工件缺陷账本：五态 diff 异常行 + 经理分类 + 规模缺失/零值 + 合规与披露
image-oracle                     1          图像呈现预言账本：方向矩阵 + 双重旋转三条件 + ICC/色彩体检 + 容器结构 + 消费者矩阵
media-trace                      1          MP4 时间轴账本：结构自洽 + 时长/编辑表 + stts/tfdt + priming/裁剪 + display matrix
media-type-check                 1          MIME 工件缺陷账本：头宽/编码字/传输编码/容器/归属五域的条款一致性
mojibake-forensics               1          乱码尸检账本：有界候选 + 每步字节证明 + 不可逆判死 + 字节工件诊断 + 语料门禁
timeseries-anomaly               1          时序工件缺陷账本：时间轴完整性 + 采样形状 + 四个确定性检测器命中段
version-audit                    1          npm 版本约束账本：R1–R8 范围语义 + 锁/manifest 双向不一致 + 收敛可行性三态 MUS + 冲突最小集
depcheck-live                    1          已装依赖引用点账本：exports 六形态解析 + 引用点五判定态 + ESM/CJS 招牌判据 + 版本行为漂移
http-semantics                   1          HTTP 语义判定账本：CORS check + 重定向逐 hop 仿真 + RFC 9111 新鲜度 + 前置条件优先级 + Vary 缓存键
merge-fidelity                   1          Merge 保真度账本：机械树复算三分类（夹带/吞掉/冲突解）+ 跨分支三态对齐 + revert 校验与重放
sqltrace                         1          SQL 血缘账本：值/控制双通道分型 + 窗口强制口径 + 写入者普查五节 + lineage diff 闸门 + 零静默诊断
subset-audit                     1          字体子集产物账本：覆盖三分类（缺源/丢产物）+ GSUB/GPOS 三元组与连字差分 + name 存活与 OS/2 位域过度声明
subtitle-preflight               1          字幕体检账本：时序 T01–T12（含 fps 漂移拟合）+ 可读性 R01–R07 + 卫生 S01–S10 + 编码回退 + 可逆修复白名单
testdeck                         1          测试历史账本：JUnit 原因码/降级 + 四类分型（精确有理数）+ p50/p95 回归三态 + 两次 run diff 三类 + 失败优先树 + 门禁
thesis-audit                     1          论文审计账本：参考文献八条格式规则 + 引用对账 + 去重与伪造信号 + AIGC 分档 + 结构/术语/图表/学校格式 + 确定性 RNG

$ byteproof check no-such --input samples/timeseries-anomaly.minimal.json
PackMissing: 未注册的器官：no-such          # 退出码 3
```

| 器官 | 版本 | 文档 |
|---|---|---|
| `artifact-drift` | 1 | [`artifact-drift.md`](artifact-drift.md) |
| `barcode-preflight` | 1 | [`barcode-preflight.md`](barcode-preflight.md) |
| `bookmark-doctor` | 1 | [`bookmark-doctor.md`](bookmark-doctor.md) |
| `browser-history-vault` | 1 | [`browser-history-vault.md`](browser-history-vault.md) |
| `circuit-detective` | 1 | [`circuit-detective.md`](circuit-detective.md) |
| `crsscope` | 1 | [`crsscope.md`](crsscope.md) |
| `cert-ledger` | 1 | [`cert-ledger.md`](cert-ledger.md) |
| `chart-integrity` | 1 | [`chart-integrity.md`](chart-integrity.md) |
| `config-drift` | 1 | [`config-drift.md`](config-drift.md) |
| `contract-drift` | 1 | [`contract-drift.md`](contract-drift.md) |
| `duplicate-docs` | 1 | [`duplicate-docs.md`](duplicate-docs.md) |
| `fund-quarter-report` | 1 | [`fund-quarter-report.md`](fund-quarter-report.md) |
| `image-oracle` | 1 | [`image-oracle.md`](image-oracle.md) |
| `media-trace` | 1 | [`media-trace.md`](media-trace.md) |
| `media-type-check` | 1 | [`media-type-check.md`](media-type-check.md) |
| `mojibake-forensics` | 1 | [`mojibake-forensics.md`](mojibake-forensics.md) |
| `timeseries-anomaly` | 1 | [`timeseries-anomaly.md`](timeseries-anomaly.md) |
| `version-audit` | 1 | [`version-audit.md`](version-audit.md) |
| `depcheck-live` | 1 | [`depcheck-live.md`](depcheck-live.md) |
| `http-semantics` | 1 | [`http-semantics.md`](http-semantics.md) |
| `merge-fidelity` | 1 | [`merge-fidelity.md`](merge-fidelity.md) |
| `sqltrace` | 1 | [`sqltrace.md`](sqltrace.md) |
| `subset-audit` | 1 | [`subset-audit.md`](subset-audit.md) |
| `subtitle-preflight` | 1 | [`subtitle-preflight.md`](subtitle-preflight.md) |
| `testdeck` | 1 | [`testdeck.md`](testdeck.md) |
| `thesis-audit` | 1 | [`thesis-audit.md`](thesis-audit.md) |

器官表按 `_workspace/target-map-20261125.tsv` 的 ②byteproof 行逐个补齐。