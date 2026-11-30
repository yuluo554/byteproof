# byteproof R2 · 真实工件与验收契约门（R2.0 实测 + R2.1a/R2.1b 实跑 + R2.2a/R2.2b 双环境）

> 本页记录 R2 的真实工件实跑证据。**R2.0 段**：真实 wheel 构建、只读 manifest、
> 受控篡改/允许噪声、核心 6 输入适配缺口、四份 schema 正负例与文件名负控。
> **R2.1a 段（§10）**：`pack inspect` / `pack accept` 已实现后的实测命令、真实 wheel
> 回执、mtime 噪声 budget 矩阵、内容篡改定位、适配层事实过滤与边界。
> **R2.1b 段（§11）**：`receipt verify` 已实现后的实测命令、真实 wheel 的 match 正例、
> 七轴第一处分歧矩阵（工件字节 / 回执摘要 / manifest / profile / 缺适配器 / 自相矛盾）。
> **R2.2a 段（§13）**：同一份 wheel 在两个独立 CI runner 上各自出回执、第三环境对照；
> rejected 回执的 verify 口径（`match` + rc0 **≠** accepted）。
> **R2.2b 段（§14）**：同一份 wheel 上的允许噪声矩阵、必需条目 1 字节的真实差异、
> 读取器失败/覆盖缺口负控；新增 `negatives` job 在 ubuntu-24.04 / windows-latest
> 两条独立 runner 上跑。
>
> §1—§12 的实测均为**同机**，不构成“第二干净环境”声明；“两个干净环境”的证明面在
> §13/§14 的 workflow 与 [`r2-second-env.md`](r2-second-env.md)。§14 的本地矩阵是
> 同机演练，CI 侧的负控 job 结论见回执（同 §13.4 的做法）。样本只提交 manifest
> 示例，**不提交 wheel**。
>
> 契约见 [`r2-byteproof-contract.md`](r2-byteproof-contract.md)，边界见
> [`r2-organ-boundaries.md`](r2-organ-boundaries.md)。

## 0. 结论速览

| 项 | 期望 | 实测 | 判定 |
|---|---|---|---|
| 真实 wheel 构建 | 从中立 HEAD 副本 `pip wheel --no-deps --no-build-isolation` | `byteproof-0.1.0-py3-none-any.whl`，822399 B，sha256 `576be7ed…b9a1` | ✅ |
| 只读读取 | 标准库 `zipfile`，前后 sha 不变 | 258/258 条目读入，前后 sha 一致 | ✅ |
| manifest 条目 | 全量、规范 ID、内容 hash、格式事实、覆盖 | 258 条目，`coverage=complete`，RECORD 258 行核对通过 | ✅ |
| 必需条目 | ≥2 个 | 2 个（包入口 + 规则包），hash 见 §3 | ✅ |
| 衔接场景 | ≥1 个 artifact/config/contract-drift | `artifact-drift` 真实 wheel 衔接（§4） | ✅ |
| 受控篡改 | 工件/条目 hash 变化且 organ 定位 | 整件 sha 变；`drift-t12` 命中 `byteproof/__init__.py`；残留 1 字节 | ✅ |
| 允许噪声 | 元数据噪声不误阻断 | 仅 mtime 变化 + `budget=["T1"]` → 1 warn + 1 info，rc0 | ✅ |
| 四份 schema | draft-07 check 4/4 | 4/4 OK | ✅ |
| 正例 | 4/4 VALID + 语义检查 | 4/4 VALID，语义 4/4 OK | ✅ |
| 负例 | 恰好 12 个且全部拒绝 | 12/12 REJECTED | ✅ |
| 文件名 | 4/4；保留名不误伤 | 4/4 PASS；`CONTRACT-001`/`COM10`/`NULL_POINT` 接受，`CON.txt`/`LPT9.x` 拒绝 | ✅ |
| 全量测试 | 12158 passed + 1 skipped | 12158 passed, 1 skipped | ✅ |
| 新增产品测试 | 0 | 0 | ✅ |
| wheel 入仓 | 0 | 0（仅 manifest 示例） | ✅ |
| R2.1a `pack inspect` / `pack accept` | 真实 wheel 可只读装载并出三态回执 | 258/258 条目、2/2 必需条目、1/1 必需器官；§10 | ✅ |
| R2.1b `receipt verify` | 第二侧重读重跑 + 第一处分歧 | 264/264 条目重读、`match` rc0；七轴篡改矩阵全部定位；§11 | ✅ |
| R2.2a 双环境回执复验 | 同一份 wheel 在两个独立 runner 各出回执，第三环境对照语义 | workflow 5 job（build / accept×2 / compare / caveat）；**本地演练**60 槽位 0 处不等、26/26 检查；实跑结论见 §13.4 与回执 | ✅ |
| R2.2a rejected 口径 | `match`+rc0 ≠ accepted | rejected 回执 verify `match` rc0，而 `result.status` 与 `recompute.status` 均 `rejected`（本地演练 8/8 断言；CI caveat job 同一组断言） | ✅ |
| R2.2b 允许噪声矩阵 | T1 放行 accepted / 空 budget rejected | 真实 wheel 265 条 `drift-t1` warn + 1 info、accepted rc0；同噪声 budget `[]` → `drift-unbudgeted` error + rejected rc1；条目内容 0/265 变化；§14.1 | ✅ |
| R2.2b 真实差异 | 必需条目 1 字节 → rejected 且定位；rejected 回执 verify match | `byteproof/__init__.py` `657b935e…`→`fb19dcf2…`；rejected rc1（`required-entry-hash-mismatch`，`field=sha256`）；verify `match` rc0 / `recompute=rejected`；§14.2 | ✅ |
| R2.2b 读取器缺口 | 截断/损坏/tar/缺器官/缺条目 均不 accepted | 截断 rc2、损坏成员 incomplete rc1、tar/tar.gz rc2、缺器官 incomplete rc1、缺条目 rejected rc1；负控 20/20 断言；§14.3 | ✅ |
| R2.2b 双环境负控 | 同一 wheel 上两条独立 runner 跑负控 | `negatives` matrix（ubuntu-24.04 / windows-latest）；run/job 结论见回执（同 §13.4 口径） | ✅ |

## 1. 开工基线（逐项复核）

```console
$ cd <repo>
$ git rev-parse HEAD                 → 31f9284db5eb1c0c5d5ff20bf2c1ab1326c7a59c
$ git rev-parse origin/main          → 31f9284db5eb1c0c5d5ff20bf2c1ab1326c7a59c
$ git branch --show-current          → main
$ git status --porcelain | wc -l     → 0
$ PYTHONPATH=src .venv/Scripts/python.exe -m byteproof.cli list | wc -l → 26
$ PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=src .venv/Scripts/python.exe \
    -m pytest tests -o addopts='' -q -p no:cacheprovider
12158 passed, 1 skipped in 61.09s (0:01:01)
```

## 2. 真实 wheel 构建（临时目录，绝不入仓）

中立副本由 `git archive HEAD` 解出，不含 `.git`；构建用系统 Python 3.12 的
`setuptools 84.2.1` / `wheel 0.48.0`，未联网安装依赖：

```console
$ mkdir -p %TEMP%\r2-byteproof-r20\src %TEMP%\r2-byteproof-r20\dist
$ cd <repo>
$ git archive --format=tar HEAD | tar -x -C %TEMP%\r2-byteproof-r20\src
$ cd %TEMP%\r2-byteproof-r20\src
$ python -m pip wheel --no-deps --no-build-isolation -w %TEMP%\r2-byteproof-r20\dist .
  Preparing metadata (pyproject.toml): finished with status 'done'
  Building wheel for byteproof (pyproject.toml): finished with status 'done'
  Created wheel for byteproof: filename=byteproof-0.1.0-py3-none-any.whl
    size=822399 sha256=576be7ed9021279fe2c00c04518548a2b5c594717dfc9e4605802a6415c2b9a1
Successfully built byteproof
```

| 项 | 值 |
|---|---|
| wheel 文件名 | `byteproof-0.1.0-py3-none-any.whl` |
| 字节数 | 822399 |
| 整件 sha256 | `576be7ed9021279fe2c00c04518548a2b5c594717dfc9e4605802a6415c2b9a1` |
| 条目数 | 258（全部 `deflate`） |
| 解压后总字节 | 2883984 |
| `*.dist-info/RECORD` | `byteproof-0.1.0.dist-info/RECORD`，258 行，逐行 sha256/size 核对通过 |
| wheel 是否入仓 | **否**（`git status` 不出现；只提交 manifest 示例） |

## 3. 只读 manifest（标准库 `zipfile`）

临时脚本 `%TEMP%\r2-byteproof-r20\tools\manifest_probe.py` 只用标准库：
`zipfile` 打开、逐条目 `read()`、原始字节 sha256、RECORD 交叉核对、读取前后整件 sha256。

```console
$ python -I tools/manifest_probe.py dist/byteproof-0.1.0-py3-none-any.whl \
      evidence/manifest.generated.json
wheel           = …\dist\byteproof-0.1.0-py3-none-any.whl
wheel size      = 822399
wheel sha256    = 576be7ed9021279fe2c00c04518548a2b5c594717dfc9e4605802a6415c2b9a1
sha after read  = 576be7ed9021279fe2c00c04518548a2b5c594717dfc9e4605802a6415c2b9a1
entries total   = 258
entries read    = 258
coverage status = complete
record verified = True (258 rows)
manifest        = …\evidence\manifest.generated.json
```

读取器身份（写入 manifest）：`python-zipfile` / `3.12.10` / `CPython` / `read-only`。
`reader.artifact_sha256_before == after == artifact.sha256`，`artifact_unchanged=true`。

格式事实：`wheel.record_verified=true`、`wheel.record_mismatches=[]`、
`zip.entry_count=258`、`zip.compression_counts={"deflate":258}`。
覆盖：`entries_total=entries_read=258`、`unread_regions=[]`、`unsupported=[]`。

**规范条目 ID**：`wheel:<artifact.sha256>!/<path>`；条目按 path 的 UTF-8 字节序排序。

### 3.1 两个验收必需条目

| path | size | sha256 | 为什么必需 |
|---|---:|---|---|
| `byteproof/__init__.py` | 333 | `657b935e03a9091728b6108940c8a6743a9246672e90232e088961474807f3d9` | 包入口：证明交付物确实包含产品代码 |
| `byteproof/data/artifact-drift.basis.json` | 4549 | `fbbffb59c077afd4125ca54a4f874a64dc4e8450f9eb70b701d4b8acd0bbbe6c` | 规则包：organ 的每条 error 依据必须随包分发 |

manifest 示例：`samples/r2-contract/artifact-manifest.example.json`
（`real_artifact=true`，`derived_from.source=git archive HEAD (31f9284…)`，
`derived_from.build_command=python -m pip wheel --no-deps --no-build-isolation .`，
sha256 `8dcbdbac61ca9141d87af4dc087df063d35f585ad48ee48f55ead84028ee9c22`，159178 B）。

## 4. 篡改 / 允许噪声 / 器官衔接

### 4.1 受控副本

| 副本 | 整件 sha256 | 目标条目 sha256 | 事实变化 |
|---|---|---|---|
| 原始 wheel | `576be7ed…b9a1` | `657b935e…f3d9` | — |
| 内容篡改 `byteproof/__init__.py`（1 字节） | `05016603…dc87` | `88503d3b…7df8` | 仅该条目内容变化；`changed_paths_by_content=["byteproof/__init__.py"]` |
| 仅元数据噪声（mtime 11:28:32→12:28:32） | `4c47de26…6c43` | `657b935e…f3d9`（不变） | 仅 `zip.mtime` 变化；`changed_paths_by_content=[]` |

工件整件 sha 变化 ≠ 内容变化：噪声副本整件 sha 变了，但 258 个条目内容 hash 全部不变。
接收结论必须按 profile 的 `allowances` 区分“允许的容器元数据噪声”与“真实内容差”。

### 4.2 `artifact-drift` 真实输入衔接

输入层把 manifest 条目转成器官已装载的 `entries`：`data` 用 base64 保真原始字节，
`facts` **只保留器官已分类的键**（`zip.mtime` / `zip.external_attr` / `zip.create_system`）。
实测把 `zip.crc32` / `zip.compress_size` / `zip.compress_type` / `zip.flag_bits` 也传进去，
会在同一 path 生成第二条 `drift-t12`，触发账本 id 冲突 `ContractError` → rc3；
这是 R2.1 必须解决的真实适配缺口（见 §5）。

内容篡改（rc=1，条目级定位）：

```console
$ byteproof check artifact-drift --input artifact-drift.tampered.json
[info] drift-cause — 最小原因集：无解；残留字节：1 :: <tree> (drift-cause@1)
[error] drift-t12 — 归一化后仍有内容字节差异（残留） :: byteproof/__init__.py (drift-t12@1)
合计 2 条，阻断 1 条（error=1 warn=0 info=1）
# rc = 1
```

仅 mtime 噪声 + profile 允许 T1（rc=0，不误阻断）：

```console
$ byteproof check artifact-drift --input artifact-drift.noise-budget-t1.json
[info] drift-cause — 最小原因集：['T1']；残留字节：0 :: <tree> (drift-cause@1)
[warn] drift-t1 — 归档 mtime 差异（构建时刻痕迹，可归一化） :: byteproof/__init__.py (drift-t1@1)
合计 2 条，阻断 0 条（error=0 warn=1 info=1）
# rc = 0
```

同一噪声但 profile 未允许 T1（rc=1，允许差由政策决定）：

```console
[error] drift-unbudgeted — 差异类别不在 budget 白名单内：T1 :: <tree> (drift-unbudgeted@1)
合计 3 条，阻断 1 条（error=1 warn=1 info=1）
# rc = 1
```

### 4.3 回执与重验（同机双目录，契约自检）

用同一 manifest + profile 分别生成两侧回执：两侧 `receipt_digest` 相同
（`97272025645e70de9ff18807ffe6c5aae94b0fef7f8aa87c80f7a7c09410e366`），
`agreement=same`；`coverage` 为 2/2 必需条目、1/1 必需器官；
findings 为 1 warn + 1 info；`status=accepted`，`exit_code=0`。

- 正例 verify：从真实 wheel + profile 重读重跑，`comparison.status=match`，`exit_code=0`。
- 篡改工件 verify：`mismatch`，第一处分歧
  `kind=artifact_sha256, left=576be7…, right=050166…`，`exit_code=1`。
- 篡改 manifest 条目 hash verify：`mismatch`，第一处分歧
  `kind=entry_hash, path=byteproof/__init__.py, left=000…, right=657b…`，`exit_code=1`；
  证明 verify 不信任回执数字，且定位到条目/字段。

**边界**：以上两侧回执在同一主机、两个独立临时目录生成；这不是 R2.2 的“第二干净环境”
声明。R2.2 必须在另一干净环境重跑并比对字节/语义。

> **R2.1b 口径修正（以 §11 为准）**：上面对“篡改 manifest 条目 hash”的第一处分歧预期
> 是 R2.0 的草案。实现后的 `receipt verify` 用**重读字节重建 manifest**、不把被改
> manifest 当比较基准，所以改 manifest 会先落在 ⑥ 输入摘要（`identity.manifest.sha256`
> 与 `reread.recomputed_manifest_sha256`），② 条目轴只比“回执声明的必需条目 vs 重读”。
> 两条都定位得到，但序号不同；契约顺序见 `r2-byteproof-contract.md` §6.1。

## 5. 核心 6 的真实输入适配缺口

| 器官 | 器官现有输入 | 真实工件缺口（不得假定器官已读文件） |
|---|---|---|
| `artifact-drift` | 两侧已装载 `entries` + `facts` + `budget` | zip 读取、条目枚举、原始字节/base64、facts 抽取；**必须过滤未分类 fact 键**，否则同 path 双 T12 → rc3 |
| `config-drift` | 已对齐差异 `entries` | 从工件识别配置、YAML/TOML 解析、结构对齐、值族归一、双侧 profile |
| `contract-drift` | 已对齐 `differences` | schema 抽取、Avro/Proto/JSON Schema 解析、逐字段 diff、policy/history |
| `depcheck-live` | `declared_deps` + `deps` + `sources` + `baselines` | `node_modules` 遍历、`package.json` 读取、文件文本与最近 `type`、源码收集 |
| `merge-fidelity` | 预抽取 merge/blob/patch-id/apply 事实 | git 子进程、worktree、`apply --check`、patch-id 绑定 |
| `version-audit` | `manifest` / `lock` IR | `package.json` / `package-lock.json` 读取、v1/v2/v3 → IR、根条目映射 |

本阶段只实测 `artifact-drift` 一条真实工件衔接；其余五项按上表登记为 R2.1/R2.2
适配缺口，未用合成输入冒充真实工件读取。

> **R2.1c 口径修正**：本表是 R2.0/R2.1a 的口径。R2.1c 已接通第二条真实衔接
> `config-drift`（**单包配置对**：同一 zip/wheel 内的 `config/old.json` 与
> `config/new.json`，JSON Pointer 叶子 diff + 值族标注；见 §12）。上表里 `config-drift`
> 的 YAML/TOML 解析、结构无关 diff、双侧 profile 仍属工具面，未做；另 4 个核心器官
> 仍未接（R2.1d+）。

## 6. Schema、正例、负例、文件名（实跑）

临时 venv/系统 Python 的 `jsonschema 4.26.0`，四份 schema 均为 draft-07；
语义检查是独立于 schema 的第二层（覆盖/状态/退出码/摘要闭包）。

```text
schema manifest draft-07 OK
schema profile  draft-07 OK
schema receipt  draft-07 OK
schema verify   draft-07 OK
schema draft-07 checks: 4/4 OK
positive manifest: VALID
positive profile : VALID
positive receipt : VALID
positive verify  : VALID
positive schema: 4/4 VALID
semantic manifest: OK
semantic profile : OK
semantic receipt : OK
semantic verify  : OK
positive semantic: 4/4 OK
negative 01 manifest missing artifact sha256       REJECTED
negative 02 manifest entry missing sha256          REJECTED
negative 03 manifest duplicate entry path          REJECTED
negative 04 profile empty required_auditors         REJECTED
negative 05 profile unknown policy version          REJECTED
negative 06 receipt accepted but coverage incomplete REJECTED
negative 07 receipt accepted but has error          REJECTED
negative 08 receipt status final                    REJECTED
negative 09 verify integrity scope correctness      REJECTED
negative 10 verify trusts receipt results           REJECTED
negative 11 verify exit_code 5                      REJECTED
negative 12 delivery_id CON                         REJECTED
negatives: 12/12 rejected
filename no colon:                         PASS
filename four suffixes / one basename:     PASS
filename same basename:                    PASS
filename staging mirrors published names:  PASS
filename checks: 4/4 pass
directory whitelist clean dir: PASS
directory whitelist catches evil.txt: PASS
directory whitelist restored: PASS
reserved-name harmless: CONTRACT-001/COM10/NULL_POINT -> ACCEPT
reserved-name blocked:  CON.txt/LPT9.x -> REJECT
reserved-name extra guards: PASS
```

12 个负例对应关系：

| # | 负例 | 拒绝层 |
|---:|---|---|
| 1 | manifest 缺 `artifact.sha256` | schema required |
| 2 | manifest 条目缺 `sha256` | schema required |
| 3 | manifest 重复条目 `path` | 语义唯一性 |
| 4 | profile `required_auditors=[]` | schema `minItems:1` |
| 5 | profile 未知政策版本 `2` | schema enum |
| 6 | receipt `accepted` 但覆盖 incomplete | 语义真值表 |
| 7 | receipt `accepted` 但有 error | 语义真值表 |
| 8 | receipt 状态 `final` | schema enum |
| 9 | verify `integrity.scope=correctness` | schema const |
| 10 | verify 信任 receipt 结果 | schema const |
| 11 | verify `exit_code=5` | schema enum |
| 12 | `delivery_id=CON` | schema 保留名 lookahead |

## 7. 样本来源与仓库边界

- `samples/r2-contract/artifact-manifest.example.json` 来自 §2 的真实 wheel：
  `real_artifact=true`，`derived_from.source` 记录 `git archive HEAD (31f9284…)`，
  `derived_from.build_command` 记录 `pip wheel --no-deps --no-build-isolation`；
  `artifact.sha256` 记录 wheel 整件 sha；`reader` 记录读取器与前后 sha。
- **不提交 wheel**、不提交构建产物、不提交本机绝对路径；manifest 内条目 path 均为
  归档内相对路径，`derived_from` 只写提交号与命令。
- profile / receipt / verify 正例只在 `%TEMP%` 生成并校验，不新增仓库文件；
  文档只引用其形状与摘要。
- 旧目录与 `_archive` 未读写未改；本批产品仓改动仅限允许清单。

## 8. 计数对账

| 项 | 本页/实测 |
|---|---:|
| `byteproof list` 器官数 | 26 |
| 核心 / 可选 / 归档 | 6 / 9 / 11 |
| 真实 wheel 条目 | 258 |
| manifest 示例条目 | 258 |
| 验收必需条目 | 2 |
| 四份 schema | 4 |
| 正例（schema） | 4/4 VALID |
| 正例（语义） | 4/4 OK |
| 负例 | 12/12 REJECTED |
| 文件名检查 | 4/4 PASS |
| 全量测试 | 12158 passed + 1 skipped |
| 新增产品测试 | 0 |
| 产品仓新增提交 | 1（文档/契约） |

## 9. R2.0 未解问题（R2.1a 收口状态）

1. **产品命令未实现** -> R2.1a 已实现 `pack inspect` / `pack accept`，R2.1b 已实现
   `receipt verify`（见 §10 / §11）。
2. **核心 6 只通了 1 条**：R2.1a 仍只接通 `artifact-drift`；`config-drift` /
   `contract-drift` / `depcheck-live` / `merge-fidelity` / `version-audit` 的工件适配器
   未接，profile 若把它们列为必需 -> `incomplete`（`required_auditor_missing_reader`），
   不得 accepted。（R2.1c 起已接通 2 条：`artifact-drift` + `config-drift` 单包配置对；
   其余 4 条仍未接，见 §12。）
3. **artifact-drift 未分类 fact 会双 T12** -> R2.1a 在适配层固定只传
   `zip.mtime` / `zip.external_attr` / `zip.create_system`；并把同 path 同规则的多 fact
   命中合并为一条 finding（账本 id 唯一性仍由 `Report` 强制）。
4. **双回执是同机双目录**：R2.1a 仍是同机；R2.2 才做第二干净环境。
5. **轮子不可逐字节复现**：R2.1a 的真实 wheel 证据同样记录本次构建的 sha，不承诺复现。
6. **本轮 schema/负例/文件名检查是临时工具** -> 与 manifest/profile/receipt 相关的
   运行时校验已迁成产品测试（`tests/test_r2_pack.py`，含与 `docs/schemas` 的机械对账）；
   `receipt verify` 的运行时校验见 `tests/test_r2_verify.py`（含 verify schema 对账 +
   自带极小 schema 校验器，不引第三方依赖）。

## 10. R2.1a 实跑（pack inspect / pack accept）

### 10.1 真实 wheel（本批构建，绝不入仓）

```console
$ git archive --format=tar HEAD | tar -x -C %TEMP%\r2-byteproof-r21a\src
$ cd %TEMP%\r2-byteproof-r21a\src
$ py -3.12 -m pip wheel --no-deps --no-build-isolation -w ../dist .
Created wheel for byteproof: filename=byteproof-0.1.0-py3-none-any.whl
  size=823485 sha256=5d746d7f0d61737fc9c2399cbf332ffaddeb555b7af8ebc9096529b6e8966df9
```

| 项 | 值 |
|---|---|
| wheel 文件名 | `byteproof-0.1.0-py3-none-any.whl` |
| 字节数 | 823485 |
| 整件 sha256 | `5d746d7f0d61737fc9c2399cbf332ffaddeb555b7af8ebc9096529b6e8966df9` |
| 条目数 / RECORD 行 | 258 / 258（`record_verified=true`，`mismatches=0`） |
| wheel 是否入仓 | **否**（只提交代码/测试/文档） |

### 10.2 命令与实测（真实 wheel）

```console
$ byteproof pack inspect --artifact dist/byteproof-0.1.0-py3-none-any.whl \
    --delivery-id BP-R2-WHEEL-R21A --out evidence/ \
    --source-label "git archive HEAD (7bf5f1a)" \
    --build-command "python -m pip wheel --no-deps --no-build-isolation ."
manifest :: BP-R2-WHEEL-R21A
artifact  byteproof-0.1.0-py3-none-any.whl (wheel, 823485 B)
sha256    5d746d7f0d61737fc9c2399cbf332ffaddeb555b7af8ebc9096529b6e8966df9
reader    python-zipfile 3.12.10 (CPython, read-only) unchanged=true
coverage  complete 258/258 entries, 2886351 B
record    verified=true rows=258 mismatches=0
# rc = 0
```

`pack accept` 用同一份 manifest + profile（必需条目 = `byteproof/__init__.py` 与
`byteproof/data/artifact-drift.basis.json`，必需器官 = `artifact-drift`）：

```console
$ byteproof pack accept --artifact dist/byteproof-0.1.0-py3-none-any.whl \
    --manifest evidence/BP-R2-WHEEL-R21A.manifest.json \
    --profile evidence/profile-strict.json --out evidence/out-accept/
receipt :: BP-R2-WHEEL-R21A (sender)
status  accepted exit=0
entries 2/2 checked
auditors 1/1 checked
findings error=0 warn=0 info=1
digest  a1eaa8137da1fe6aed5ce17cdd028e1698ce4807e3dd4bf6fc2a7aa00fb47e1b
# rc = 0
```

接受的唯一 finding 是 `drift-cause`（info）：`minimal_cause_set=[]`、`residue_bytes=0`
——**只说明 manifest 声明与重读一致**，不是版本间差异结论。

### 10.3 篡改 / 噪声矩阵（同一真实 wheel 的受控副本）

| 场景 | 副本做法 | profile | 结论 |
|---|---|---|---|
| 原始 | — | budget `[]` | `accepted` rc0，2/2 条目、1/1 器官 |
| 仅 mtime 噪声 | 重打包，所有条目时间 +1h，内容与 RECORD 不变 | budget `["T1"]` | **accepted rc0**：258 条 `drift-t1` warn + 1 info，无 `drift-unbudgeted` |
| 同一噪声 | 同上 | budget `[]` | **rejected rc1**：1 条 `drift-unbudgeted` error（evidence `unbudgeted=["T1"]`）+ 258 warn |
| 内容篡改 | 改 `byteproof/__init__.py` 1 处字节并同步 RECORD，重打包 | budget `[]`，`--baseline` 原 wheel | **rejected rc1**：`required_entry_hash_mismatch` + `drift-t12`（error）定位 `byteproof/__init__.py`（`location.field=content`）与 RECORD |

内容篡改回执摘要 `d7c137d1af6159413dab365bbddcf3a4d11f116776042928b66c55f028f17bf0`；
同输入两次运行摘要一致，`--party sender` 与 `--party receiver` 的 `receipt_digest` 相同
（`party` 与 `comparison` 不进摘要）。

### 10.4 适配层事实过滤（R2.0 缺口的处理）

- 只传器官已分类的三个键：`zip.mtime`（T1）、`zip.external_attr`（T3/T7）、
  `zip.create_system`（T7）；`zip.crc32` / `zip.compress_size` / `zip.compress_type` /
  `zip.flag_bits` 一律不传，避免同 path 双 `drift-t12` -> 账本 id 冲突 rc3。
- **实测修正**：manifest 里的 `zip.external_attr` 是 hex 字符串（`"81b60000"`），而
  `attribute.classify_fact` 用 `int(value)` 取权限位；直接传 hex 会 `ValueError` -> 0，
  把任何 external_attr 差异误判成 T12。适配层统一转成**十进制字符串**后再传。
- 同 path 同规则的多 fact 命中（如 external_attr 的 T7 + create_system 的 T7）合并为
  一条 finding，`evidence.merged_keys` 记录被合并的键；合并只发生在同 id 上，
  `Report` 仍会对任何残留重复 id 报契约违约。
- 器官输入 `data` 传**原始字节**（同进程调用，不走 JSON/base64），因此 `residue_bytes`
  是真实字节数，不是 base64 字符数。

### 10.5 无 `--baseline` 时的比较基准（明确声明）

不传 `--baseline` 时：left = **manifest 声明的条目事实** + 已核验的条目字节，
right = 重读 observed。因此它只回答「manifest 与实际工件是否一致」；
`residue_bytes=0` **不是**“两份工件原始字节 residual 为 0”，也**不是**版本间结论。
非 profile 必需条目的内容变化在无 baseline 时不可判（manifest 已被重读核验为自洽）；
要覆盖全量差异必须传 `--baseline`。该边界在 R2.1a 测试里有正反两条锁定
（`test_accept_non_required_content_change_needs_baseline`）。

### 10.6 R2.1a 边界（不得外推）

1. `receipt verify` 在 R2.1b 已实现（§11）：第二侧重读重跑 + 第一处分歧；但仍是**同机**，
   且重算只覆盖 `artifact-drift`。R2.1a 阶段的单侧回执里 `comparison.agreement` 仍恒为
   `not_compared`、`counterpart` 以本侧摘要占位（显式标 `not_compared`），不冒充已比对。
2. `party` 身份是固定标签（`sender` / `receiver` + `byteproof <version>`），不是密码学
   主体；双方应传**同一字节**的 manifest/profile（`identity.*.sha256` 按文件字节计）。
3. 读取器只支持 wheel/zip；tar/tar.gz 的 profile -> `incomplete`（`reader_missing`）。
4. 核心 6 只有 `artifact-drift` 接通；其余 5 个若为必需 -> `incomplete`。
5. 同机实测，不是第二干净环境（R2.2）。
6. 不做安全结论：`accepted` 只表示“按该 profile 的必需项与允许差通过”，不表示漏洞、
   许可证或运行时行为正确。

## 11. R2.1b 实跑（receipt verify）

> 本节全部实测在**同一台主机**的 `%TEMP%` 多个独立输出目录完成。**不是** R2.2 的
> “第二干净环境”声明，也不构成“双边复验完成/安全已证明”。

### 11.1 真实 wheel（本批构建，绝不入仓）

```console
$ # 工作树（= 本批提交内容）复制到 %TEMP%\r2-byteproof-r21b\src（不含 .git/.venv/tests）
$ cd %TEMP%\r2-byteproof-r21b\src
$ py -3.12 -m pip wheel --no-deps --no-build-isolation -w ../dist .
Created wheel for byteproof: filename=byteproof-0.1.0-py3-none-any.whl
  size=860502 sha256=f8c9f3c542d40ebda3177d9f49a2d1fb9d7d3c5554d1c0a6fa65e1574fbf73c2
$ .venv/Scripts/byteproof.exe pack inspect --artifact <wheel> \
    --delivery-id BP-R2-WHEEL-R21B --out <out>
# rc = 0
```

| 项 | 实测 |
|---|---|
| 工件 | `byteproof-0.1.0-py3-none-any.whl`，860502 B |
| 整件 sha256 | `f8c9f3c5…73c2` |
| 条目 | **264 / 264**（`coverage=complete`，RECORD 264 行核对通过） |
| 读取 | 前后 sha 一致（`artifact_unchanged=true`），未压缩字节 3021478 B |
| 轮子可复现性 | 不承诺逐字节复现；每次构建记录当时 sha |

profile：必需条目 2 个（`byteproof/__init__.py` + `byteproof/data/artifact-drift.basis.json`）、
必需器官 1 个（`artifact-drift` v1，adapter `artifact-drift.container-facts/1`，
`required_checks=["drift-t12"]`）、`allowances.metadata_facts=[zip.mtime/T1]`、`budget=["T1"]`。

### 11.2 正例：inspect → accept → verify

```console
$ .venv/Scripts/byteproof.exe pack accept --artifact <wheel> --manifest <manifest> \
    --profile <profile> --out <out>
receipt :: BP-R2-WHEEL-R21B (sender)
status  accepted exit=0        entries 2/2 checked        auditors 1/1 checked
findings error=0 warn=0 info=1 digest  7413968b…76e7
$ .venv/Scripts/byteproof.exe receipt verify --artifact <wheel> --manifest <manifest> \
    --profile <profile> --receipt <receipt> --out <out>
verify  :: BP-R2-WHEEL-R21B (verifier)
manifest claimed=1d45ca96…e3fc recomputed=1d45ca96…e3fc match=true
recompute accepted entries=2/2 auditors=1/1 findings error=0 warn=0 info=1
compare  match exit=0 mismatches=0      # rc = 0
```

| 槽 | 实测 |
|---|---|
| `comparison` | `status=match`、`first_divergence=null`、`mismatch_count=0`、`exit_code=0` |
| `reread` | 264/264；`artifact_sha256_before == after`；`manifest_match=true`（claimed=recomputed=`1d45ca96…e3fc`） |
| `recompute` | `performed=true`、`source=artifact+profile`、两个 `trusted_*=false`、`status=accepted`、coverage 2/2 + 1/1、`finding_counts={error:0,warn:0,info:1,blocking:0}` |
| `integrity` | `scope=artifact_and_inputs`，三项重核全 `true` |
| `receipt_ref` | `status=accepted`、`receipt_digest=7413968b…76e7`、`sha256=1894341e…8c5f` |
| 落盘 | `BP-R2-WHEEL-R21B.verify.json` 发布；`.staging/` 空 |

### 11.3 篡改/输入矩阵（同机实测，逐项对撞）

| 探针 | 做法 | 实测 |
|---|---|---|
| 工件字节变化（条目不变） | 同一 wheel 追加 16 字节（文件名不变，zip 仍可读） | `mismatch` rc1；第一分歧 `sequence=0`、`kind=artifact_sha256`、`identity.artifact.sha256`（`f8c9f3c5…` vs `f47b948f…`）；`manifest_match=false`；`recompute.status=accepted`（重算不吃旧回执的结论）；`mismatch_count=4` |
| 回执摘要单独改 | `receipt_digest=0…0` | `mismatch` rc1；第一分歧 `sequence=35`、`field=receipt_digest`；`mismatch_count=2`（自洽 + 与重算摘要） |
| manifest 容器事实改 | 改一条 `zip.mtime` | `mismatch` rc1；第一分歧 `sequence=33`、`field=identity.manifest.sha256`；`manifest_match=false`；`mismatch_count=3` |
| profile 必需条目 hash 改 | 改 `required_entries[0].sha256` | `mismatch` rc1；第一分歧 `sequence=4`、`kind=entry_hash`、`coverage.required_entries.expected_sha256 @byteproof/__init__.py`；`recompute.status=rejected`；`mismatch_count=11` |
| 必需器官缺适配器（profile 与回执同源） | `organ=merge-fidelity` | `incomplete` rc1；`first_divergence=null`、`mismatch_count=0`；`recompute.status=incomplete`（auditor 0/1）—— 双方一致但仍是 **incomplete，不得 match** |
| 回执只改计数不加缺陷 | `result.error_count=1` | `contract_breach` rc3；`receipt.result.error_count 必须等于 findings 里 error 条数`；不发布最终件，`.staging/` 留 `staged_only=true` 诊断 |
| 缺回执文件 | 指向不存在的路径 | rc2；`.staging/` 诊断 `comparison.status=invalid_input`；不发布最终件 |

### 11.4 R2.1b 边界（不得外推）

1. `receipt verify` 的 `match` 是**同机第二侧**的对照结论：证明“同一份字节 + 同一份 profile
   重跑得到同一张回执”，**不**证明双边/双机，也不证明安全。**跨环境**的证明属 §13
   （R2.2a，两个独立 CI runner）；且 `match` 本身也不表示工件 accepted（契约 §6.2）。
2. 重算只覆盖 `artifact-drift` 一条真实适配；其余核心 5 个若为必需 -> `incomplete`。
3. 读取器只有 wheel/zip；tar/tar.gz 与不可读容器 -> rc2（与 `pack inspect` 同口径），
   不是“第二侧已验”。
4. 带 `--baseline` 的回执（版本间差异归因）不可从 artifact+profile 复现，会以
   `mismatch` 出现；`receipt verify` 不接 `--baseline`。
5. `identity.artifact.filename` 属身份：即使字节相同，换文件名也是 `mismatch`（①第二槽）。
6. 回执的 `party` / `parties` / `comparison` 不参与对照（范围 = `identity+coverage+
   findings+result`），所以“谁签的、上次比过没有”不会把 match 判成 mismatch。
7. 部分失败保留：`invalid_input` / `contract_breach` 只写 `.staging/<id>.verify.json`
   诊断片段（`staged_only=true`），不覆盖上一次最终件、不冒充结论。

## 12. R2.1c 实跑（`config-drift` 单包配置对）

### 12.1 口径与适配

| 项 | 值 |
|---|---|
| 适配器 | `config-drift.json-pair/1`（`src/byteproof/pack/config_pair.py`） |
| 工件 | **真实 zip**（`zipfile` 构造，绝不入仓）：`config/old.json` + `config/new.json` + 普通条目 |
| 读取 | 适配器按条目名重读字节，必须与本次重读条目的 `sha256` + `size_bytes` 相等（不等 → rc3） |
| 器官输入 | `{entries, params}`，`params` 恒为 `{}`（不引入 profile 新字段） |
| diff | JSON Pointer 叶子级（RFC 6901；数组用索引）；`changed` / `added` / `removed` |
| 值族 | 适配层标注（quantity / duration / decimal / bool / null / string；两族皆可解析且不等 → `ambiguous_unit_family`），归一与分类仍由器官判定 |
| 回执定位 | `location.path = "config/new.json#/<pointer>"`（`removed` 指 `config/old.json`）、`entry_id = zip:<整件 sha>!/config/new.json`、`field = 末段名` |

### 12.2 判定矩阵（实跑，zip 头含构建时刻，不承诺逐字节复现）

| 场景 | 事实 | 实测 |
|---|---|---|
| 资源收缩 | `resources.limits.memory: "1Gi" -> "512Mi"`（路径 `/spec/template/spec/containers/0/resources/limits/memory`） | `rejected` rc1；findings = `cfg-gate`(error,blocking) + `cfg-resource-shrink`(warn) + `cfg-summary`(info)；`blocking_reasons=["error_finding"]`；auditor `records=3`；必需条目 2/2、必需器官 1/1 checked |
| 纯书写 | `maxSurge: "1.0" -> "1"` | `accepted` rc0；`cfg-cosmetic`(info) + `cfg-summary`(info)；阻断 0 |
| 无差异 | 两份快照相同 | `accepted` rc0；只有 `cfg-summary`(info)，`summary.total=0` |
| 不可判定 | 中性路径 `"5m" -> "6m"`（quantity 与 duration 都能解析且不等） | `cfg-indeterminate`(warn, reason=`ambiguous_unit_family`) + `cfg-gate`(error, reason=`indeterminate`) → `rejected` rc1 |
| 新增键 | `spec.paused: true`（旧快照没有） | `cfg-config-change`(warn) + `cfg-gate`(error) → `rejected` rc1 |
| 缺成员 | zip 里只有 `config/new.json` | auditor `missing_reader` → `incomplete` rc1，`required_auditor_missing_reader`；**不得 accepted** |
| 内容非法 | JSON 非法 / 顶层数组 / 重复键 | rc2（输入不合法），不产出回执 |
| 适配器伪造字节 | monkeypatch 返回与重读条目不符的字节 | rc3（契约违约），不产出回执 |
| 内容篡改 | 改 zip 内 config 字节并重新 inspect，用旧 profile 验收 | `rejected`，两条 `required-entry-hash-mismatch` 分别定位 `config/old.json` / `config/new.json`；覆盖 summary `incomplete` |
| 第二侧重验 | 同一份工件 + profile 重跑 | `comparison=match` rc0、`first_divergence=null`、`mismatch_count=0`、`recompute.status=rejected`（与回执一致） |
| 伪造回执 | 改 `cfg-resource-shrink` 的 evidence 并重封摘要 | `mismatch` rc1，第一分歧 `kind=finding`、`field=findings.evidence` |

### 12.3 R2.1c 边界（不得外推）

1. **单包配置对不是双边**：没有第二个工件、没有第二份 manifest；不得写成“双边/双交付
   复验完成”。
2. 只接 JSON：YAML/TOML/INI/.env/HCL 解析、结构无关 diff、默认值 profile 双侧施加未做。
3. 只新增 `config-drift` 一个器官适配；`contract-drift` / `depcheck-live` /
   `merge-fidelity` / `version-audit` 与 tar/tar.gz 仍未做（R2.1d+）。
4. 不做跨值族判等（`"1Gi"` vs `1073741824`）；空容器按 `{}`/`[]` 字样参比；子树被标量
   替换会表现为若干 `removed` + 一个 `added`。
5. 同机实测，不是第二干净环境（R2.2）；也不回答 correctness 或安全。
6. 四份 schema、samples、`src/byteproof/auditors/*` 判定逻辑本批未改。

### 12.4 计数对账（本地实跑）

| 项 | 值 |
|---|---|
| 新增产品测试 | `tests/test_r2_config_pack.py` 20 项（CLI 判定面 + 适配器 unit + monkeypatch 哨兵） |
| 全量测试 | **12337 passed + 1 skipped**（收集 12338；R2.1c 基线 12320+1，本批 +17，未削弱） |
| 布局门 / 脱敏门 | `tools/check_sprint_layout.py` 全绿 / `tools/check_desensitized.py` 0 命中 |
| `byteproof list` | 26（未新增器官） |

## 13. R2.2a 双环境实跑（独立 CI runner）

### 13.1 装配

| 件 | 位置 | 职责 |
|---|---|---|
| workflow | `.github/workflows/r2-double-env.yml` | build（构建唯一 wheel）→ accept×2（ubuntu / windows 独立 runner）→ compare → caveat |
| harness | `tools/r2_double_env.py` | `profile` / `accept` / `compare` / `caveat` 四种装配模式；**不是独立验证器** |
| 测试 | `tests/test_r2_double_env.py` | 17 项：profile 绑定、双跑确定性、对照正负例、rejected 口径 |
| 口径页 | [`r2-second-env.md`](r2-second-env.md) | workflow 结构、允许/不允许的差异、边界 |

三条不许越界：`build` 只构建一次 wheel（`pip wheel` 不逐字节可复现，见 §2）；
`accept` 必须是两个**不同 runner**（`compare` 的 `distinct_env_labels` 拒绝同机双目录）；
`src/byteproof/**`、四份 schema、既有 `ci.yml` 本批**零改动**。

### 13.2 本地演练（**同机**，只验装配链，不是第二环境）

用 workflow 里逐字相同的命令在一份临时 bundle 上跑通整条链（`bundle/dist` +
`bundle/artifacts` → `out/{sender,receiver}` → `semantics.json`）：

| 项 | 实测 |
|---|---|
| wheel | `byteproof-0.1.0-py3-none-any.whl`，868402 B，sha256 `9993c532…79c04` |
| 条目 | 265 / 265（`coverage=complete`，RECORD 265 行核对通过） |
| profile | sha256 `46e99484…1131c7f`；必需条目 2（`byteproof/__init__.py` + `byteproof/data/artifact-drift.basis.json`）、必需器官 1（`artifact-drift` v1 / `drift-t12`）、`metadata_facts=[]` / `budget=[]` |
| 回执 | 两侧（sender / receiver）均 `accepted` rc0，`receipt_digest` **相同**：`b5237806…93bd4a0` |
| verify | 四张（2 侧 × 2 party）全 `match` rc0、`mismatch_count=0`、`recompute.status=accepted` |
| compare | 60 个槽位 0 处不等、26/26 检查通过、`first_divergence=null`、rc0 |
| 观测 | 同 party 的 receipt / verify 两个目录**逐字节相同**（`observed.*_bytes_equal` 四格全 `true`） |
| 确定性 | 同一 bundle 同标签双跑：`out/` 整棵树逐字节一致；`semantics.json` 双跑逐字节一致 |
| 反例 | ① 两侧同标签 → `distinct_env_labels` 红、rc1；② 改 B 侧首条 finding 的 evidence 并重封摘要 → rc1、第一处分歧 `party=sender kind=findings`、`cross_party_digest_equal` 红；③ 两侧不同 wheel → rc1、第一分歧 `identity.artifact.sha256` |

同机演练的绿**不是**“已双环境”：它只能证明 harness 与产品命令在一条链上工整。
第二环境的证据只有 §13.4 的两个 runner run。

### 13.3 rejected 口径（本批新增的硬口径）

构造：把 bundle 里 profile 的 `scope.required_entries[0].sha256` 改坏一位**到副本**
（`657b935e03a9…` → `057b935e03a9…`），用这份 profile 验真实 wheel，再用同一份 profile
重验那张回执：

| 槽 | 实测 |
|---|---|
| `pack accept` | `result.status=rejected`、`blocking_reasons=["required_entry_hash_mismatch"]`、`required_entry_checked=1/2`、rc1 |
| `receipt verify` | `comparison.status=match`、`first_divergence=null`、`mismatch_count=0`、**rc0** |
| `recompute.status` | `rejected`（与回执一致 —— 一致不等于通过） |
| `receipt_ref.status` | `rejected` |
| 断言 | 8/8 全过（`receipt_rejected` / `accept_rc1` / `verify_comparison_match` / `verify_rc0` / `recompute_rejected` / `receipt_ref_rejected` / `no_first_divergence` / `match_is_not_accepted`） |

**一句话**：verify 的 `match` / rc0 只回答“这张回执是不是从这份字节 + 这份 profile 算出来的”，
**不**回答“工件能不能收”。收货结论只看 `receipt.result.status` 与 `recompute.status`。
该口径写进契约 §6.2 与 §7，并由 `tests/test_r2_double_env.py` 三项测试锁死；
**未改任何 schema**（verify JSON 顶层 `additionalProperties=false` 且无 `notes` 槽，
要写进 JSON 就得改形状，不在本批授权内）。

### 13.4 实跑记录

workflow 只能在 push 之后产生 run，所以 **run id / URL / 逐 job conclusion 记在审计回执**
`R2-byteproof-R22a-done.json`（`double_env_run_id` / `double_env_url` / `double_env_jobs[]`，
以及既有 `ci.yml` 的 `ci_run_id` / `ci_jobs[]`）。重放：

```console
$ gh run list --workflow=r2-double-env.yml --limit 3
$ gh run view <run-id> --json jobs --jq '.jobs[] | "\(.name) \(.conclusion)"'
$ gh run download <run-id> -n r2-compare -D <dir>   # semantics.json
$ gh run download <run-id> -n r2-caveat  -D <dir>   # caveat/summary.json
```

### 13.5 R2.2a 边界（不得外推）

1. **只覆盖一个 delivery / 一份 profile / 一个器官适配**（`artifact-drift`）；
   `config-drift`（R2.1c 已接通）未进本批 profile，其余核心 4 个仍缺。
2. **tar / tar.gz 仍未接**：读取器只有 wheel/zip。
3. **噪声矩阵未做**：本批 `metadata_facts=[]` / `budget=[]`（零允许），
   “两环境元数据噪声由 budget 放行”的矩阵属 R2.2b。
4. **不是安全结论**：`accepted` 只表示“按该 profile 的必需项与允许差通过”。
5. **两个 runner 是 GitHub 托管环境**，不是两台物理机/两个网络域；
   证明的是“离开本机仍一致”，不证明供应链或隔离。
6. **wheel 不逐字节可复现**：跨 run 的 wheel sha 不同；“同一份字节”由单次构建 + artifact
   分发保证。
| CI | 新 sha 5/5 success（run id / headSha / 各 job 见同批 `records/`） |

## 14. R2.2b 实跑（允许噪声 / 真实差异 / 读取器缺口）

### 14.1 装配

| 件 | 位置 | 职责 |
|---|---|---|
| workflow | `.github/workflows/r2-double-env.yml` | `build` 追加 `negatives` matrix（ubuntu-24.04 / windows-latest）：同一份 wheel/manifest/profile，**不重建** |
| harness | `tools/r2_double_env.py` | 新增 `noise` / `diff` / `gaps` 三模式；clean 的 `accept` / `compare` / `caveat` 行为未改 |
| 测试 | `tests/test_r2_double_env.py` | 新增 6 项（既有 17 项不删不弱化）：噪声矩阵、真实差异、非必需条目拒绝、缺口负控、双跑确定性、无本机路径；全量 **12343 passed + 1 skipped**（基线 12337+1） |

三条纪律：负控工件全部由**真实容器**字节派生（重打包 / 改 1 字节 / 改 1 个压缩字节 /
tar 打包），不用合成 JSON；`--out` 之外一个字节不写（bundle 前后 sha 全等，测试锁死）；
`src/byteproof/**`、四份 schema、`samples/**`、`ci.yml` 零改动。

### 14.2 本地实跑（同机，只验装配与产品口径）

真实 wheel 由 `git archive HEAD` 中立副本构建：`byteproof-0.1.0-py3-none-any.whl`，
868664 B，sha256 `c6528cd9…cbce6`，265 条目、RECORD 265 行核对通过；profile 与 R2.2a
同一份（sha256 `46e99484…131c7f`，必需条目 2 / 必需器官 1，`budget=[]`）。

#### 14.2.1 允许噪声（仅容器元数据）

噪声副本：按**原条目顺序**重打包，把每个条目的 `date_time` +1h；`compress_type` /
`external_attr` / `create_system` / 条目内容 / RECORD 全部保留。实测：整件 sha256
`c6528cd9…` → `eab91b74…`，条目内容 **0/265 变化**、RECORD 字节相等。

| 场景 | profile（同一副本派生） | 实测 |
|---|---|---|
| 同一噪声 + 允许 T1 | `budget=["T1"]`、`metadata_facts=[{zip.mtime,T1}]`，`--baseline` 原 wheel | **accepted rc0**；265 条 `drift-t1` warn + 1 条 `drift-cause` info；无 `drift-unbudgeted`、无 blocking |
| 同一噪声 + 不允许 T1 | 原 profile（`budget=[]` / `metadata_facts=[]`），`--baseline` 原 wheel | **rejected rc1**；1 条 `drift-unbudgeted` error（`unbudgeted=["T1"]`、`budget=[]`）+ 265 warn + 1 info |
| 对照：同一噪声副本自证 | `budget=["T1"]`，**无** `--baseline` | **accepted rc0**（只有 `drift-cause` info）；`receipt verify` **match** rc0 / `mismatch_count=0` |

**为什么必须带 `--baseline`**：不传 baseline 时，`pack accept` 的左值就是**本工件重读出来的
manifest 事实**，mtime 噪声在两侧同时存在、T1 不可见（第三行 `drift-t1=0`）。这不是漏报：
T1 归因需要一份**另一份真实工件**作基线。反过来，一旦回执带 `--baseline`，`receipt verify`
**不能**复现它（verify 不接 baseline，R2.1b §7.4 已登记）：

| 噪声 T1 回执的重验（同 artifact+profile） | 实测 |
|---|---|
| `comparison.status` | `mismatch`（269 个槽位不等；第一处分歧 `coverage.auditors.records` 266 vs 1） |
| `recompute.status` | `accepted`（无 baseline 的自然结果） |
| `recompute.finding_counts` | `{error:0, warn:0, info:1}`（回执侧 warn=265） |
| 结论 | **已知边界，不冒充 `match`**；噪声的验收结论以 `pack accept` 的三态为准 |

该边界在 `noise/summary.json` 里以 `boundaries.baseline_receipt_verify` 显式记录，
并由 `t1_baseline_verify_is_documented_mismatch` 断言锁死（不是“观察值”，是必须为
mismatch 且 recompute 必须 accepted、recompute warn 必须为 0）。

#### 14.2.2 真实差异（不漏）

对 `byteproof/__init__.py` 改 **1 字节**并**同步 RECORD**，其余条目字节与顺序不变
（`changed_paths = [目标条目, RECORD]`）；用原 profile（该条目**原** sha）验收：

| 槽 | 实测 |
|---|---|
| `pack accept`（无 baseline） | `rejected` rc1；`blocking_reasons=["required_entry_hash_mismatch"]` |
| coverage 行 | `status=hash_mismatch`；`expected=657b935e…`、`observed=fb19dcf2…` |
| 定位 | `acceptance:required-entry-hash-mismatch@byteproof/__init__.py`，`location.field=sha256`、`entry_id=wheel:<改坏件 sha>!/…` |
| `receipt verify`（同一改坏件） | `comparison=match`、`mismatch_count=0`、`first_divergence=null`、rc0 |
| `recompute` / `receipt_ref` | 均 `rejected` —— **match 不表示 accepted** |
| 补充：`--baseline` 原 wheel | 同一处差异被 organ 归因成 **2 条 `drift-t12`**（目标条目 + RECORD），`location.field=content`，rejected rc1 |

没有为“让 T12 出现”而给主路径加 baseline：主路径的证据是**验收层**的必需条目 hash 失配
（profile 必需条目 = 验收分母），带 baseline 的变体只补 organ 级定位，不参与 verify 口径。

#### 14.2.3 读取器失败 / 覆盖缺口

| 负控 | 实际命令（相对） | 实测 rc / 状态 | 定位 |
|---|---|---|---|
| 截断容器（尾部 -300 B，连 EOCD 切掉） | `pack inspect` | **rc2** `input_invalid`，不产出 manifest | `工件不是可读 zip/wheel 容器：File is not a zip file` |
| 损坏成员（条目压缩数据改 1 字节，中央目录完好） | `pack inspect` → `pack accept` | inspect **rc1** + manifest `coverage=incomplete`；accept **incomplete rc1** | `unread_regions=[{kind:read_error,path:errcode_atlas/data/catalog.json}]`；`incomplete_reasons` 含 `manifest_incomplete`、`unsupported_region` |
| tar | `pack inspect` / `pack accept`（wheel manifest） | **rc2** `input_invalid` / **rc3** `contract_breach`（工件与 manifest 非同一份字节） | `本批读取器只支持 wheel/zip；tar 读取器属 R2.1b+` |
| tar.gz | 同上 | **rc2** / **rc3** | 同上（`tar.gz`） |
| 未接通器官（`merge-fidelity` 设为必需） | `pack accept` | **incomplete rc1** | `coverage.auditors[merge-fidelity].status=missing_reader`、`incomplete_reasons=[required_auditor_missing_reader]` |
| profile 必需条目缺失（`byteproof/gap/not-in-artifact.py`） | `pack accept` | **rejected rc1** | coverage 行 `status=missing`；`acceptance:required-entry-missing@byteproof/gap/not-in-artifact.py`；`blocking_reasons=[required_entry_missing]` |

**tar 的口径要说清**：`pack inspect` 对 tar/tar.gz 是**输入不合法 rc2**（与 R2.1b §7.3 同口径），
**不是** `incomplete`。accept 侧的 `reader_missing → incomplete` 分支需要一份该容器的
manifest，而产品没有 tar 读取器、产不出这种 manifest；本批不手写合成 manifest 冒充，
也不把 rc2 写成 incomplete。

### 14.3 双环境执行

`negatives` job 与 `accept` 同形：`needs: build`、matrix `[ubuntu-24.04, windows-latest]`、
Python `3.12.10`、下载同一个 `r2-bundle`（wheel/manifest/profile），**三步分开**跑
`noise` / `diff` / `gaps`（哪一格静默放行就红在哪一格）。clean 的 `accept` / `compare` /
`caveat` 逻辑**未改**，`compare` 仍只对 clean 正例执行。

本地同机绿**不是**“双环境负控已验”：第二环境的证据是 workflow 里两条独立 runner 的
job 结论与 run id，记在审计回执（`double_env_jobs[]` 与 `negatives[]`），同 §13.4 口径。

### 14.4 R2.2b 边界（不得外推）

1. **噪声矩阵用 `--baseline` 表达**；带 baseline 的回执不可由 `receipt verify` 复现
   （产品边界）。要“noise 回执也 verify match”，需给 verify 接 `--baseline`（产品改动，
   不在本批授权内）。
2. **tar / tar.gz 读取器仍未接**：CLI 只有 rc2，accept 的 incomplete 分支不可达。
3. **其余核心器官仍缺**：只有 `artifact-drift` / `config-drift` 接通；profile 必需其余核心
   一律 incomplete（`missing_reader`）。
4. **跨补丁 `reader.version` 互验仍未证明**：本批两侧仍钉 `3.12.10`（§13.3/`r2-second-env.md` §3.1）。
5. **单一 delivery / 单份 wheel**：多 delivery、多 profile、第二工件仍未做。
6. **不是安全结论**：accepted 只表示“按该 profile 的必需项与允许差通过”。