# byteproof R2 · 真实工件与验收契约门（R2.0 实测）

> 本页记录 R2.0「真实工件与验收契约门」的实跑证据：真实 wheel 构建、只读 manifest、
> 受控篡改/允许噪声、核心 6 输入适配缺口、四份 schema 正负例与文件名负控。
>
> **不实现** `pack inspect` / `pack accept` / `receipt verify` 产品命令；不新增器官；
> 不改 `src/` / `tests/`。样本只提交 manifest 示例，**不提交 wheel**。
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

## 9. 未解问题

1. **产品命令未实现**：`pack inspect` / `pack accept` / `receipt verify` 仍是目标契约；
   本阶段不新增运行时代码与产品测试。
2. **核心 6 只通了 1 条**：仅 `artifact-drift` 完成真实 wheel 衔接；`config-drift` /
   `contract-drift` / `depcheck-live` / `merge-fidelity` / `version-audit` 的适配器未接，
   未用合成 JSON 冒充。
3. **artifact-drift 未分类 fact 会双 T12**：适配层需过滤或器官扩展 fact 分类；
   本阶段不改 `src/`，登记为 R2.1 硬前置。
4. **双回执是同机双目录**：不是 R2.2 的第二干净环境；R2.2 必须另机重跑并比对。
5. **轮子不可逐字节复现**：manifest 记录的是本批临时构建的 wheel sha；
   审计可重建同版本 wheel，但不保证 zip 时间戳等导致整件 sha 相同。
6. **本轮 schema/负例/文件名检查是临时工具**：位于 `%TEMP%`，未入产品测试；
   R2.1 必须把这些断言迁成产品测试，避免只靠文档口径。
7. **未做**：漏洞扫描、许可证法律意见、运行时沙箱、会话过程取证；这些不在本阶段
   `accepted` 的语义内。