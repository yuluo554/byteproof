# byteproof（原 errcode-atlas）

> 给 `EACCES`、`ECONNREFUSED`、`exit 137`、`errno 28` 这类问题一张**带出处、能机器校验、并且明说"这里不可唯一归因"**的判定表。
>
> 版本：`v0.1.0`（M0 骨架）。状态与里程碑见 `plan/05-里程碑与发布.md`。

**给定「一个数字 + 一个平台 + 一个语境」，它能不能被唯一归因；能，归到哪一条；不能，为什么要说"不能"。**

不是一个错误码字典检索工具，也不是"帮我修这个 bug"。本工具回答的只有一件事：**这个数字在这个平台上到底是什么意思**。

---

## byteproof（Stage 1 内核；旧入口 errcode-atlas 已于 2026-11-25 退役）

本仓正在收敛成 **byteproof**：字节层缺陷取证引擎 —— 给定工件，判「哪里不对」，
每条结论都必须挂**可复核的规则登记**（`rule_id` + `rule_version`）；没有依据不许下 `error`。

内核骨架已就位（`src/byteproof/`）。旧入口 `errcode-atlas` 已于 2026-11-25 退役；
旧包 `errcode_atlas` 仍可用模块方式运行，器官（auditor）逐个迁入后再删旧包。

> **身份（2026-11-25 起，轨AD D）**
> - 仓库名 / 产品名 / 主 CLI：**`byteproof`**
> - **发行包名：`byteproof`**（原 `errcode-atlas`；PyPI 旧名实测 404、未发布，改名无迁移包袱）
> - **旧 CLI `errcode-atlas` 已于 2026-11-25 退役**（`[project.scripts]` 只剩 `byteproof`）；
>   旧包 `src/errcode_atlas` 仍可用模块方式 `python -m errcode_atlas …` 运行。
>   这是「旧包代码可留、可执行入口不许留」的口径。
> - 本 README 下文的 `errcode-atlas …` 示例是**旧包历史示例**，已改为 `python -m errcode_atlas …` 模块方式；
>   新入口 `byteproof` 只提供 `list` / `check`，不迁旧子命令

---

## R2 主体：双边工件验收（`pack inspect` / `pack accept` / `receipt verify` 已实现）

> 交付双方用**同一份验收约定**，各自离线生成**同一张验收回执**；争议定位到工件条目、
> 字段或字节。不是泛化“缺陷账本”，也不以预解析 JSON 冒充真实工件读取。

| 对象 | 落盘文件名 | 作用 |
|---|---|---|
| `artifact-manifest` | `<delivery_id>.manifest.json` | 工件身份、规范条目 ID、内容 hash、格式事实、覆盖/未读区域 |
| `acceptance-profile` | `<delivery_id>.profile.json` | 验收范围、必需条目/器官、允许差、budget、政策版本 |
| `acceptance-receipt` | `<delivery_id>.receipt.json` | `accepted` / `rejected` / `incomplete`、覆盖矩阵、缺陷位置/规则/证据、双方对照 |
| `receipt-verify` | `<delivery_id>.verify.json` | 从真实工件 + profile 重读重跑，第一处分歧 |

三条设计红线：

1. **真实工件**：manifest 必须来自真实工件字节的只读读取（记录读取前后 sha256），
   未支持/未覆盖区域显式标记；缺必检读取器或覆盖不全只能是 `incomplete`，不得 `accepted`。
2. **政策驱动**：允许差、budget、必需条目/器官只在 profile；内容 hash 变化永不允许，
   T12 不得进 budget；缺必检项不得通过。
3. **重验不信任回执**：`receipt-verify` 只以真实工件 + profile 重算，
   `trusted_receipt_numbers` / `trusted_receipt_results` 必须为 `false`；
   `integrity`（字节/输入摘要）与 `recompute`（语义）分开。

```console
$ byteproof pack inspect --artifact demo-1.0-py3-none-any.whl --delivery-id BP-R2-WHEEL-001 --out out
$ byteproof pack accept  --artifact demo-1.0-py3-none-any.whl \
    --manifest out/BP-R2-WHEEL-001.manifest.json \
    --profile out/BP-R2-WHEEL-001.profile.json --out out
$ byteproof receipt verify --artifact demo-1.0-py3-none-any.whl \
    --manifest out/BP-R2-WHEEL-001.manifest.json \
    --profile out/BP-R2-WHEEL-001.profile.json \
    --receipt out/BP-R2-WHEEL-001.receipt.json --out out [--json]
```

`receipt verify` 的五态对照：`match`(0) / `mismatch`(1) / `incomplete`(1) /
`invalid_input`(2) / `contract_breach`(3)。第一处分歧的确定性顺序是
**① 整件 sha → ② 必需条目（path UTF-8 序）→ ③ 必需器官（字典序）→ ④ findings
（path, rule_id, finding_id）→ ⑤ result 计数与原因 → ⑥ profile/manifest 摘要 →
⑦ 回执摘要**；`match` 时 `first_divergence=null`。`match`/`mismatch`/`incomplete` 发布
`<delivery_id>.verify.json`；`invalid_input`/`contract_breach` 只留 `.staging/` 诊断。

聚合退出码沿用 **0/1/2/3**：0 = accepted 且无阻断；1 = rejected/incomplete/必需未检/
verify mismatch 或 verify incomplete；2 = 输入不合法；3 = 契约违约。该口径不改变单器官
`check` 的语义。**`receipt verify` 的 0 只表示 `comparison=match`**（被核回执被准确复现），
不表示工件 accepted —— 一条 rejected 回执被准确复现时 verify 也是 rc0，收货结论看
`result.status` 与 `recompute.status`。26 个器官维持 **核心 6 / 可选 9 / 归档 11**，本阶段不退场。

- 契约（含 §6.1 重验口径、§6.2 rejected 口径与七轴槽位）：[`docs/r2-byteproof-contract.md`](docs/r2-byteproof-contract.md)
- 真实工件门实测（R2.0 wheel 258 条目/12 负例、R2.1a 回执、R2.1b verify 264 条目、R2.2a 双环境）：
  [`docs/r2-artifact-gate.md`](docs/r2-artifact-gate.md)
- 第二干净环境（两个独立 CI runner：build 一次 wheel → ubuntu/windows 各出回执 → 第三环境对照）：
  [`docs/r2-second-env.md`](docs/r2-second-env.md)
- 器官边界与输入适配缺口：[`docs/r2-organ-boundaries.md`](docs/r2-organ-boundaries.md)
- manifest 示例（来自真实 wheel，不含 wheel）：[`samples/r2-contract/artifact-manifest.example.json`](samples/r2-contract/artifact-manifest.example.json)

```console
$ byteproof list
artifact-drift               1          构建产物差异账本：结构对齐 + T1–T12 归因 + 残留字节 + 最小原因集
barcode-preflight            1          条码印前账本：GS1 校验/语义 + 符号可行性 + 静区/放大率/DPI/条高/颜色 + 阈值三态
bookmark-doctor              1          收藏夹体检账本：三态失效判定（规则优先+保守冲突+锚点硬门）+ URL 规范化去重 + 未访问画像分档
browser-history-vault        1          浏览器历史档案账本：隐私门禁（私密排除/敏感打码）+ 会话切分 + 覆盖缺口 + 遗忘宝藏四条件 + 主题聚类 + 字 n-gram 检索
circuit-detective             1          黑盒电路账本：三值 unit-delay 仿真 + NOT/AND/OR 精确 DP 最少门求解 + 种子确定性关卡 + 全表比对判定 + CRC16 回放短码
crsscope                      1          空间参考账本：声明-内容一致性五项 + GCJ-02/BD-09 假设评分与三段残差 + 跨实现差分 + RFC 7946 结构七项 + 瓦片轴序五项
cert-ledger                  1          证书台账缺陷账本：去重配对 + 过期/强度/权限/孤儿/重复 + 容器信号 + 基线差异
chart-integrity              1          图表工件缺陷账本：九条反误导规则 + 逐值溯源 + 样本量门禁 + 误差棒来源
config-drift                 1          配置差异账本：值族归一 + 六类影响分类 + semver 子类 + gate 门禁
contract-drift               1          契约差异账本：R1–R7 规则 + 三值 severity + 七档 policy + 四态 blast_radius
duplicate-docs               1          文档工件缺陷账本：正文归一化后按精确 Jaccard 判同源重复
fund-quarter-report          1          基金季报工件缺陷账本：五态 diff 异常行 + 经理分类 + 规模缺失/零值 + 合规与披露
image-oracle                 1          图像呈现预言账本：方向矩阵 + 双重旋转三条件 + ICC/色彩体检 + 容器结构 + 消费者矩阵
media-trace                  1          MP4 时间轴账本：结构自洽 + 时长/编辑表 + stts/tfdt + priming/裁剪 + display matrix
media-type-check             1          MIME 工件缺陷账本：头宽/编码字/传输编码/容器/归属五域的条款一致性
mojibake-forensics           1          乱码尸检账本：有界候选 + 每步字节证明 + 不可逆判死 + 字节工件诊断 + 语料门禁
timeseries-anomaly           1          时序工件缺陷账本：时间轴完整性 + 采样形状 + 四个确定性检测器命中段
version-audit                1          npm 版本约束账本：R1–R8 范围语义 + 锁/manifest 双向不一致 + 收敛可行性三态 MUS + 冲突最小集
depcheck-live                1          已装依赖引用点账本：exports 六形态解析 + 引用点五判定态 + ESM/CJS 招牌判据 + 版本行为漂移
http-semantics               1          HTTP 语义判定账本：CORS check + 重定向逐 hop 仿真 + RFC 9111 新鲜度 + 前置条件优先级 + Vary 缓存键
merge-fidelity               1          Merge 保真度账本：机械树复算三分类（夹带/吞掉/冲突解）+ 跨分支三态对齐 + revert 校验与重放
sqltrace                     1          SQL 血缘账本：值/控制双通道分型 + 窗口强制口径 + 写入者普查五节 + lineage diff 闸门 + 零静默诊断
subset-audit                 1          字体子集产物账本：覆盖三分类（缺源/丢产物）+ GSUB/GPOS 三元组与连字差分 + name 存活与 OS/2 位域过度声明
subtitle-preflight           1          字幕体检账本：时序 T01–T12（含 fps 漂移拟合）+ 可读性 R01–R07 + 卫生 S01–S10 + 编码回退 + 可逆修复白名单
testdeck                     1          测试历史账本：JUnit 原因码/降级 + 四类分型（精确有理数）+ p50/p95 回归三态 + 两次 run diff 三类 + 失败优先树 + 门禁
thesis-audit                 1          论文审计账本：参考文献八条格式规则 + 引用对账 + 去重与伪造信号 + AIGC 分档 + 结构/术语/图表/学校格式 + 确定性 RNG
```

契约（唯一入口 / 缺陷账本 / 退出码）见 [`docs/byteproof.md`](docs/byteproof.md)。
与其余三个产品共用 `SKELETON-SPEC`：账本 = **缺陷账本**（`error` / `warn` / `info`），
`basis_ref` = 规则登记（`rule_id` + `rule_version`），退出码 `0/1/2/3`。

| 器官（auditor） | 来源 | 状态 |
|---|---|---|
| `artifact-drift` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/artifact-drift.md)） |
| `barcode-preflight` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/barcode-preflight.md)） |
| `bookmark-doctor` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/bookmark-doctor.md)） |
| `browser-history-vault` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/browser-history-vault.md)） |
| `circuit-detective` | 迁自 target-map ② 行（Node/mjs 源） | 已迁入 v1（[文档](docs/circuit-detective.md)） |
| `crsscope` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/crsscope.md)） |
| `cert-ledger` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/cert-ledger.md)） |
| `chart-integrity` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/chart-integrity.md)） |
| `config-drift` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/config-drift.md)） |
| `contract-drift` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/contract-drift.md)） |
| `duplicate-docs` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/duplicate-docs.md)） |
| `fund-quarter-report` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/fund-quarter-report.md)） |
| `image-oracle` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/image-oracle.md)） |
| `media-trace` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/media-trace.md)） |
| `media-type-check` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/media-type-check.md)） |
| `mojibake-forensics` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/mojibake-forensics.md)） |
| `timeseries-anomaly` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/timeseries-anomaly.md)） |
| `version-audit` | 迁自 target-map ② 行（Node/mjs 源） | 已迁入 v1（[文档](docs/version-audit.md)） |
| `depcheck-live` | 迁自 target-map ② 行（Node/mjs 源） | 已迁入 v1（[文档](docs/depcheck-live.md)） |
| `http-semantics` | 迁自 target-map ② 行（MCP 壳留旧仓，只迁判定） | 已迁入 v1（[文档](docs/http-semantics.md)） |
| `merge-fidelity` | 迁自 target-map ② 行 | 已迁入 v1（[文档](docs/merge-fidelity.md)） |
| `sqltrace` | 迁自 target-map ② 行（sqlglot 解析留输入层） | 已迁入 v1（[文档](docs/sqltrace.md)） |
| `subset-audit` | 迁自 target-map ② 行（fontTools 读取留输入层；license-gate 不迁） | 已迁入 v1（[文档](docs/subset-audit.md)） |
| `subtitle-preflight` | 迁自 target-map ② 行（Node/mjs 源；SRT/VTT/ASS 解析留输入层，报告渲染留宿主） | 已迁入 v1（[文档](docs/subtitle-preflight.md)） |
| `testdeck` | 迁自 target-map ② 行（SQLite 读写留输入层；CLI/TUI/导出留宿主） | 已迁入 v1（[文档](docs/testdeck.md)） |
| `thesis-audit` | 迁自 target-map ② 行（docx 读取/GUI/CLI 留输入层与宿主） | 已迁入 v1（[文档](docs/thesis-audit.md)） |
| — | ② 全部 23 个 auditor 迁入完成 | — |

跑一次审计（工件 = 时序长表解析后的 JSON；规则包随包分发，不需要额外参数）：

```bash
# 装好后用新入口：
byteproof check timeseries-anomaly --input samples/timeseries-anomaly.minimal.json

# 源码树未装包时用模块方式：
PYTHONPATH=src py -3.12 -m byteproof.cli check timeseries-anomaly \
  --input samples/timeseries-anomaly.minimal.json
```

该命令在本仓当前状态下 **7 条记录、全部 `warn`、阻断 0 条、退出码 0**
（逐条账本见 [`docs/timeseries-anomaly.md`](docs/timeseries-anomaly.md) §3）。
`--json` 给机器可读账本（同一输入两次运行字节一致），`--input -` 读 stdin。

单包验收（R2.1a：`pack inspect` / `pack accept`，真实 wheel/zip 只读装载）：

```bash
# 1) 只读装载真实工件 -> artifact-manifest（.staging/ 先写，通过后原子发布）
byteproof pack inspect --artifact dist/byteproof-0.1.0-py3-none-any.whl \
  --delivery-id BP-R2-WHEEL-001 --out out/ --source-label "git archive HEAD (<sha>)"

# 2) 按 profile 重读验收 -> acceptance-receipt（accepted / rejected / incomplete）
byteproof pack accept --artifact dist/byteproof-0.1.0-py3-none-any.whl \
  --manifest out/BP-R2-WHEEL-001.manifest.json \
  --profile out/BP-R2-WHEEL-001.profile.json \
  --out out/ --party sender
```

`pack accept` 不信任 manifest 里的数字：条目事实一律从工件重读；manifest 与重读不一致
即契约违约（退出码 3）。内容差要传 `--baseline <旧工件>` 才做两份真实工件之间的差异归因；
不传时比较基准只回答「manifest 与实际工件是否一致」，不声称版本间原始字节 residual。

第二侧重验（R2.1b：`receipt verify`）：

```bash
# 3) 重读工件 + 重跑 profile 必需器官 -> 与被核回执对照 -> receipt-verify
byteproof receipt verify --artifact dist/byteproof-0.1.0-py3-none-any.whl \
  --manifest out/BP-R2-WHEEL-001.manifest.json \
  --profile out/BP-R2-WHEEL-001.profile.json \
  --receipt out/BP-R2-WHEEL-001.receipt.json \
  --out out/ --party-id verifier [--json]
```

它两次只读装载同一份字节（一次按 manifest 声明的 limits 重建 manifest 身份，一次按
profile `budget` 重跑），再用 `pack accept` 的同一纯函数重算回执；被核回执的数字与结论
都不进入重算。对照范围是 `identity + coverage + findings + result`，所以 `party` /
`comparison` 的差异不会把 match 判成 mismatch。

第二器官真实适配（R2.1c：`config-drift` 单包配置对）：

```bash
# 工件（zip/wheel）里带 config/old.json 与 config/new.json 两份快照；
# profile 的 required_auditors 写 organ=config-drift + input_adapter=config-drift.json-pair/1
byteproof pack accept --artifact cfg-1.0.zip \
  --manifest out/BP-CFG-1.manifest.json \
  --profile out/BP-CFG-1.profile.json --out out/ --party sender
```

适配器只从真实 zip 读这两个条目（字节与本次重读条目的 sha256 钉死），做 JSON Pointer
叶子级 diff 并标注值族，再交给器官判定影响类与 gate；`params` 恒为 `{}`，不引入 profile
新字段、不改四份 schema、不改器官判定。缺成员 → `incomplete`；JSON 非法/非对象 → rc2；
字节对不上 → rc3。这是**单包内的配置变更包**，不是两份独立交付物的双边对照，也不构成
“双边复验完成/第二干净环境/安全已证明”。

边界：已接通 `artifact-drift` 与 `config-drift` 两个器官（其余核心 4 个未接）、只支持
wheel/zip（tar/tar.gz 未做）、也不回答 correctness。上面这条链的实测都在同机；**跨环境**
的证明只有 R2.2a 的两个独立 CI runner
（[`docs/r2-second-env.md`](docs/r2-second-env.md)），且它也只覆盖一个 delivery / 一个器官。
契约与实测见 [`docs/r2-byteproof-contract.md`](docs/r2-byteproof-contract.md)、
[`docs/config-drift.md`](docs/config-drift.md) §1.1 与
[`docs/r2-artifact-gate.md`](docs/r2-artifact-gate.md) §11 / §13。

---

## 为什么需要它

同一台机器、同一时刻，两个运行时对**同一个错误名**给出两个数值：

```console
$ node -e "console.log(require('os').constants.errno.EADDRINUSE)"
100

$ py -c "import errno; print(errno.EADDRINUSE)"
10048
```

同一台机器、同一时刻，三个平台对**同一个常量名**给出三个数值（逐条读自公开头文件，见 `data/README.md` §1）：

| 常量 | Linux | macOS | Windows（Node / VC） |
|---|---:|---:|---:|
| `EAGAIN` | **11** | **35** | 11 |
| `EADDRINUSE` | **98** | **48** | **100** |
| `ECONNREFUSED` | **111** | **61** | **107** |

**同一列的四个数字，没有一个能跨平台通用。** 而模型的默认行为是"记住一个"然后到处用。

`exit 137` 也一样必须先问平台：POSIX 惯例是 `128 + n`，`128 + 9 = 137` → `SIGKILL`。
但这**只是惯例，不是标准**，而且 `SIGSTOP` 在 Linux 是 19、在 macOS 是 17 —— 同一个 `147` 归到的不是同一个信号。

---

## 判定结果有五个态（不是"对/错"两态）

| 判定态 | 含义 |
|---|---|
| `UNAMBIGUOUS` | 该数字在该平台该域下唯一对应一个常量 |
| `AMBIGUOUS-SAME-PLATFORM` | 同平台同域内一数多名（Linux `SIGABRT` 与 `SIGIOT` 同为 6） |
| `AMBIGUOUS-CROSS-PLATFORM` | 给了数字但未给平台，且各平台不一致 |
| `PLATFORM-ABSENT` | 该常量在该平台**不存在**（macOS 无 `SIGSTKFLT`） |
| `UNKNOWN` | 编目内无此值（可能为私有/自定义错误码） |

`AMBIGUOUS-*` 与 `PLATFORM-ABSENT` **不是失败态，是正确的判定结果**。
强制给出一个唯一答案比不答更有害 —— 这是本项目全部设计的出发点。

---

## 安装与用法

M0 骨架期：编目尚未填充（`data/catalog/*.yaml` 只有表头），因此判定会返回 `UNKNOWN`。
这与"工具坏了"是两个不同的信号：`UNKNOWN` 的退出码是 **3**，"有答案但不可归因"是 **1**。

```bash
py -3.12 -m venv .venv
./.venv/Scripts/python.exe -m pip install -e ".[dev]"

export PYTHONPATH=src
py -3.12 -m errcode_atlas --version
py -3.12 -m errcode_atlas build --check
py -3.12 -m errcode_atlas explain 98 --platform linux
py -3.12 -m errcode_atlas exitcode 137 --platform linux
```

旧 console script 已退役；用 `python -m errcode_atlas`（模块）或新入口 `byteproof`（`list` / `check`）：

```bash
python -m errcode_atlas explain EADDRINUSE --platform linux
python -m errcode_atlas exitcode 1 --platform linux --json
python -m errcode_atlas build --check
python -m errcode_atlas selftest
python -m errcode_atlas bench
```

### 平台取值

`linux` / `macos` / `win32-node` / `win32-python`。

**Windows 必须二选一**：`--platform win32` 会被拒绝（退出码 4）并提示两个视角 ——
因为同一台机器上 Node 与 Python 给的 errno 数值**不同**（上面那个 `100` / `10048`）。

### 本工具自身的退出码

见 `data/README.md` §5.1（唯一定义处）。

| 退出码 | 含义 |
|---:|---|
| `0` | 判定完成，结果可唯一归因 |
| `1` | 判定完成，结果**不可唯一归因**（`AMBIGUOUS-*` / `PLATFORM-ABSENT` / `UNATTRIBUTABLE`） |
| `3` | 算不了（编目未覆盖此值 / 域不支持） |
| `4` | 用法错误 |

`1` 与 `3` 必须是两个码：**"有答案但不确定"与"我不知道"不是一件事**。

---

## 开发

```bash
py -3.12 tools/check_sprint_layout.py     # 布局门
py -3.12 tools/check_desensitized.py      # 脱敏门
py -3.12 tools/verify_gates.py            # 两道门的变异验证（逐组必须变红）
py -3.12 tools/build_catalog.py --check   # 生成器冻结态校验
py -3.12 -m pytest -q
```

### 前置条件

* **就地复算编目**：先跑 `py -3.12 tools/build_catalog.py --out src/errcode_atlas/data`
  （`data/catalog/*.yaml` 是唯一编目真相源；`src/errcode_atlas/data/catalog.json` 是它的冻结产物）。
* 本仓使用 `src` 布局：不装包直接跑时 **必须** `PYTHONPATH=src`（CI 每个 job 都设了）。
* 无 `.git` 的解包树同样可跑全部命令（门与测试都不读 git 元数据）。

---

## 免责

> 本工具给出的是**公开头文件与官方文档的编目结果**，不是对任何具体崩溃的成因判断。
> `UNATTRIBUTABLE` / `AMBIGUOUS` 是**正确且常见**的结论，**不代表工具失效**。
> `128+n` 是 **POSIX 惯例而非标准**，`sysexits` 是**约定而非标准** —— 两者在报告中都如此标注。

**纯本地，零上传**：编目随包分发，运行期不联网；报告不含用户路径与进程信息。

---

## 文档索引

| 文件 | 内容 |
|---|---|
| `plan/01-题目文档.md` | 题目与边界 |
| `plan/02-架构与技术选型.md` | 分层、决策 D1–D8 |
| `plan/03-模块详设.md` | 四模块与判定顺序 |
| `plan/04-数据计划.md` | 数据来源与真值纪律 |
| `plan/05-里程碑与发布.md` | 里程碑 DoD 与已知未验证项 |
| `data/README.md` | **口径唯一定义处**（§5） |
| `AGENTS.md` | 仓库锚点：新对话第一件事 |

## License

MIT