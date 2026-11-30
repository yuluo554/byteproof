# byteproof R2 · 第二干净环境回执复验（R2.2a）

> **状态：R2.2a 已实现。** 同一份真实 wheel 由 `.github/workflows/r2-double-env.yml`
> 的 build job **构建一次**，再由 **ubuntu-24.04 / windows-latest 两个独立 CI runner**
> 各自生成 sender + receiver 两张验收回执并各自 `receipt verify`，最后在第三个 runner
> 逐槽对照两侧语义。
>
> 这一页回答的是：「同一份字节在两个干净环境里得到的是不是同一份验收结论」。
> 它**不是**安全结论，也**不是**对全部器官/全部格式的覆盖 —— 见 §9。
>
> 契约见 [`r2-byteproof-contract.md`](r2-byteproof-contract.md)，实测与判定矩阵见
> [`r2-artifact-gate.md`](r2-artifact-gate.md)。

## 1. 为什么必须是真的两个 runner

R2.1b 的 `receipt verify` 是**同机第二侧**：同一台机器上重读同一份字节、重跑同一份
profile，证明「这张回执能被复现」。它挡不住三类东西，恰恰是 R2.2 要挡的：

| 只在同机成立的东西 | 会被什么抓到 |
|---|---|
| 本机残留的 `.venv` / 系统包 / 环境变量 | 干净 runner 上没有这些 |
| 大小写不敏感的文件系统、CRLF 默认、路径分隔符 | windows / ubuntu 两侧对照 |
| 「我在同一个目录跑了两遍」冒充两个环境 | `compare` 要求两侧 `os_label` **不同** |

所以本批不提供「同机双目录」这条捷径：`accept` job 是
`matrix.os = [ubuntu-24.04, windows-latest]` 的两条独立 runner，`--os-label` 直接取
`${{ matrix.os }}`；`compare` 把「两侧标签相同」判成 `distinct_env_labels=false` → **exit 1**。

## 2. workflow 结构

`.github/workflows/r2-double-env.yml`（`on: push` to `main` + `workflow_dispatch`，
`permissions: {}`，`concurrency` 同分支新推取消旧 run）。

```text
build (ubuntu-24.04)                         ← wheel 只在这里构建一次
  checkout → setup-python 3.12.10（四个 job 同一个补丁版本，见 §3.1）
  pip install -e ".[dev]" "setuptools>=68" wheel
  pip wheel --no-deps --no-build-isolation -w bundle/dist .
  pack inspect  → bundle/artifacts/<id>.manifest.json
  r2_double_env.py profile → bundle/artifacts/<id>.profile.json
  upload-artifact  r2-bundle  (wheel + manifest + profile, 14 天)
        │
        ├──────────────┬─────────────────────────────┐
        ▼              ▼                             ▼
accept (ubuntu-24.04)  accept (windows)          caveat (ubuntu-24.04)
  同一份 wheel          同一份 wheel               rejected 口径
  sender+receiver       sender+receiver
  + 各自 verify          + 各自 verify
  r2-receipts-ubuntu-24.04   r2-receipts-windows-latest
        └──────────────┴──────────────┐
                                      ▼
                              compare (ubuntu-24.04)
                     逐槽对照两侧语义 + 两侧 verify
                     upload-artifact  r2-compare (semantics.json)
```

| job | runner | 产物 artifact | 红即意味着 |
|---|---|---|---|
| `build` | `ubuntu-24.04` + Python 3.12.10 | `r2-bundle` | 真实 wheel 构建不出来 / 真实工件装不进 manifest / 仓里出现了 wheel |
| `accept (ubuntu-24.04)` | `ubuntu-24.04` + Python 3.12.10 | `r2-receipts-ubuntu-24.04` | 该工件在 ubuntu 干净环境里没过自己声明的 profile，或回执不可复现 |
| `accept (windows-latest)` | `windows-latest` + Python 3.12.10 | `r2-receipts-windows-latest` | 同上，windows 侧 |
| `compare` | `ubuntu-24.04` + Python 3.12.10 | `r2-compare` | 两侧语义有实质差异，或两侧其实是同一个环境 |
| `caveat` | `ubuntu-24.04` + Python 3.12.10 | `r2-caveat` | rejected 回执的口径破了（§7） |

**为什么 ubuntu 侧钉 `ubuntu-24.04` 而不是 `ubuntu-latest`**：`ubuntu-latest` 现在解析到
**Ubuntu 26.04**，而 actions/python-versions 只为 3.12.10 发布过 linux 20.04/22.04/24.04
的预置资产，26.04 上 `setup-python` 直接报
`The version '3.12.10' with architecture 'x64' was not found for Ubuntu 26.04`
（R2.2a-fix1 实测，run 46377048010，build job 10 秒即红）。3.12 系里**没有任何补丁**
同时具备 ubuntu-26.04 与 win32-x64 资产（交集为空），所以“同一补丁钉两边”必须连镜像
一起钉：`ubuntu-24.04` 有 3.12.10、`windows-latest` 也有。

钉镜像**没有**稀释第二环境的语义：两侧仍是不同 OS / 文件系统 / 路径规则 / 大小写规则；
被拿掉的只是「Python 补丁版本」这一个不该进被测集合的变量（§3.1）。

artifact 只装结论对象：`manifest` / `profile` / `receipt` / `verify` / `summary` /
`semantics.json`。wheel 只出现在 `r2-bundle` 里作为**本次 run 的临时分发件**；
build job 另跑一步 `git ls-files '*.whl'`，仓内出现 wheel 就红。

## 3. 「同一份 wheel 字节」是怎么被证明的

wheel 的 zip 头带构建时刻，`pip wheel` **不承诺逐字节可复现**（R2.0 实测：同一棵树两次
构建字节数相同、sha256 不同）。所以：

1. **只构建一次**：`build` job 产出唯一的 `bundle/dist/<wheel>`，由 artifact 分发；
   `accept` / `compare` / `caveat` 里都没有 `pip wheel`。
2. **manifest 由该 wheel 生成**：`pack inspect` 的 `artifact.sha256` 就是那份字节的摘要。
3. **两侧回执各自携带同一摘要**：`receipt.identity.artifact.sha256`。
4. **compare 再对一次账**：拿 `--bundle` 里 wheel 的实际 sha256 去比四张回执
   （2 侧 × 2 party）的 `identity.artifact.sha256`，以及 `identity.manifest.sha256` /
   `identity.profile.sha256`。任一处不齐 → `same_wheel_*` / `same_manifest_*` /
   `same_profile_*` 检查为 false → exit 1。

`tools/r2_double_env.py` 的 `profile` / `accept` 模式在装配前也会自己核一遍
`manifest.artifact.sha256 == 传入 wheel 的 sha256`，不一致直接 rc2 ——
「拿 A 的 manifest 去验收 B」不能静默通过。

### 3.1 受控变量：`reader.version` 是 Python **补丁版本**，且在哈希覆盖范围内

这是 R2.2a 首推（run 46375991976）抓到的那一格，口径必须写死，否则“同一份字节”会被
误读成“必然同一份 manifest”：

```text
manifest.reader.version = "%d.%d.%d" % sys.version_info[:3]      # src/byteproof/pack/reader.py
```

- 它是**生成方（`pack inspect`）运行时的 Python 补丁版本**，不是读取器协议版本；
- 它在 `manifest` 里，因此进 `manifest` 的摘要，进而进 `receipt.identity.manifest.sha256`
  与 `receipt_digest`；
- `receipt verify` 按契约 §6.1 第 3 步**从字节重算**读取器事实，再用「claimed vs recomputed
  的规范 JSON 摘要」做逐字节对照（`reread.manifest_match`、槽位 ⑥
  `identity.manifest.sha256`）。

于是：**两个环境的 Python 补丁版本不同 ⇒ 同一份 wheel、同一份 profile 也会得到不同的
manifest 摘要 ⇒ `comparison=mismatch`（rc1）。** 首推实测：

| 侧 | Python | claimed manifest sha256 | recomputed manifest sha256 | verify |
|---|---|---|---|---|
| build + accept (ubuntu-latest = 26.04) | 3.12.16 | `2f42d92b…a862c3` | `2f42d92b…a862c3` | `match` rc0 |
| accept (windows-latest) | 3.12.10 | `2f42d92b…a862c3` | `e4aee67c…d85d622` | `mismatch` rc1（第一分歧 `#34 reread.recomputed_manifest_sha256`） |

整份 manifest 的差异只有 **1 个键**：`.reader.version`（`3.12.16` -> `3.12.10`）。
265 个条目、`receipt.status=accepted`、`receipt_digest` 两侧**完全一致**。

**处置（R2.2a-fix1 → fix2）**：四个 job 钉 `python-version: "3.12.10"`，并把 ubuntu 侧
镜像钉成 `ubuntu-24.04`（`build` / `compare` / `caveat` 的 `runs-on`，以及 accept matrix 的
ubuntu 腿显式写 `ubuntu-24.04`）。理由不是“让门变绿”，而是**把补丁版本从被测变量里拿掉**：
R2.2 要比的是 OS / 文件系统 / 路径 / 容器环境，不是 Python 补丁差异。

fix1（只钉补丁、不钉镜像）实测失败，值得记下来：`ubuntu-latest` 现在 = Ubuntu 26.04，
而 3.12.10 只有 linux 20.04/22.04/**24.04** 资产，于是 `setup-python` 直接红
（run 46377048010，`The version '3.12.10' with architecture 'x64' was not found for
Ubuntu 26.04`）。3.12 系里两平台的补丁交集为空，所以补丁与镜像必须一起钉。

三条纪律配套：

1. **不降级口径**：没有 skip / allow-list / `continue-on-error`，没有“忽略 `reader.version`”，
   `receipt verify` 与 `compare` 的判定面一个字节都没放宽；
2. **不是同机双目录**：两侧仍在 `ubuntu-24.04` / `windows-latest` 两个独立 runner
   （`compare` 的 `distinct_env_labels` 仍然拒绝同标签）；
3. **钉镜像 ≠ 稀释第二环境**：被拿掉的只有「Python 补丁版本」这一个变量；OS 内核、
   文件系统、路径分隔符与大小写规则、CRLF 默认、可用工具链仍然是两套。

仍未消除的前提（写在这里，别当已解决）：**跨补丁版本的互验能力并未被证明**。
本 workflow 只证明“补丁版本相同时，两个 OS 环境一致”；若要证明“不同补丁版本也能互验”，
必须改 `reader_identity` 的口径（把验证方运行时版本与工件事实分开）或改 verify 的对照范围
—— 两者都动 `src/**` 与 R2.1 语义，属 R2.2b，不在本批授权内。

## 4. 两个 runner 上各跑什么

每个 `accept` job 对**同一份** wheel / manifest / profile 跑两组（`--party sender`,
`--party receiver`）：

```console
$ python tools/r2_double_env.py accept --bundle bundle --out out \
    --party sender --os-label <matrix.os>
$ python tools/r2_double_env.py accept --bundle bundle --out out \
    --party receiver --os-label <matrix.os>
```

每次内部是两条产品命令，harness 只做装配：

```console
$ byteproof pack accept     --artifact <wheel> --manifest <m> --profile <p> \
                            --out out/<party> --party <party>
$ byteproof receipt verify  --artifact <wheel> --manifest <m> --profile <p> \
                            --receipt out/<party>/<id>.receipt.json \
                            --out out/<party> --party-id <party>
```

产物布局（`out` 就是上传的 artifact 根）：

```text
out/
  sender/BP-R2-DOUBLE-001.receipt.json
  sender/BP-R2-DOUBLE-001.verify.json
  sender.summary.json
  receiver/BP-R2-DOUBLE-001.receipt.json
  receiver/BP-R2-DOUBLE-001.verify.json
  receiver.summary.json
```

`<party>.summary.json` 是 harness 自己的**索引**（不是契约对象）：环境标签、bundle 三份
输入的摘要、回执/verify 的文件名与字节摘要、`receipt_digest`、两侧结论。consumer
（`compare`）读它，但会逐项与实际文件的字节摘要对齐，对不上就 rc2。

profile（`profile` 模式生成，schema `byteproof.r2.profile/1`）：

| 项 | 值 |
|---|---|
| `delivery_id` | `BP-R2-DOUBLE-001` |
| `scope.artifact_format` | 取自 manifest（`wheel`） |
| `scope.required_entries` | `byteproof/__init__.py`（代码源）+ `byteproof/data/artifact-drift.basis.json`（数据源），hash 取自**工件字节** |
| `scope.required_auditors` | `artifact-drift` v1，adapter `artifact-drift.container-facts/1`，`required_checks=["drift-t12"]` |
| `allowances.metadata_facts` / `budget` | **`[]` / `[]`**：两侧读同一份字节，任何元数据差异都是真差异 |
| `allowances.content_hash_change` | `never`（常量） |
| profile 内的路径 | **零**：不写本机绝对路径，同输入双跑字节一致 |

## 5. compare 的判据

`compare` 的输出 `semantics.json`（schema `byteproof.r2.double-env.semantics/1`）**只有结论**，
不含时间戳、主机名、绝对路径；文件标签一律是相对该侧根目录的正斜杠路径。

**逐槽顺序**（对齐契约 §6 的 ①—⑤，每 party 30 格、两侧共 60 格）：

| 段 | 槽位 |
|---|---|
| artifact | `identity.artifact.{sha256,filename,format,size_bytes}` |
| 必需条目 | 按 path 排序：`{expected_sha256,observed_sha256,status}` |
| 必需器官 | 按 organ 排序：`{status,records,version,required}` |
| 覆盖摘要 | `coverage.manifest_status` + `coverage.summary` 五项 |
| findings | 投影（finding_id / rule_id / severity / blocking / location / evidence）+ 其规范摘要 |
| result | 四个计数 + `receipt.status` + `blocking_reasons` / `incomplete_reasons` |
| 摘要 | 回执自身 `receipt_digest` |

**检查项 26 条**（任一条 false → exit 1）：

| id | 断言 |
|---|---|
| `distinct_env_labels` | 两侧 `os_label` 必须不同（同机双目录冒充两个环境的唯一防线） |
| `same_wheel_{a,b}_{sender,receiver}` | 四张回执的整件 sha 都等于 bundle 里那份 wheel 的 sha |
| `same_manifest_*` / `same_profile_*` | 四张回执的 manifest / profile 摘要都等于 bundle 里的输入 |
| `digest_self_consistent_*` | `receipt_digest` 与自身 `identity+coverage+findings+result` 自洽 |
| `verify_match_*` | 每个 verify 都是 `comparison=match` 且 `exit_code=0` |
| `verify_recompute_consistent_*` | `recompute.status` 与被核回执的 `status` 一致 |
| `cross_party_digest_equal` | 四张回执摘要全等（`party` 不进摘要，这是契约 §5.3 的直接推论） |

`first_divergence` 取最小 `sequence`，字段是 `{sequence,party,kind,field,left_value,
right_value}`；`match=false` 时它一定非 `null`。

## 6. 允许 / 不允许的差异

| 差异 | 判定 |
|---|---|
| 回执文件的 `party` / `party_id` / `comparison.counterpart` | **允许**（`receipt_digest` 范围不含它们，契约 §5.3） |
| 两侧回执/verify 的**字节**（同 party 也不同） | 记为 `observed.*_bytes_equal=false`，不单独判失败 —— 但它意味着有东西越出了 `party` 范围，应当去查 |
| `receipt_digest` 不等 | **不允许**（`cross_party_digest_equal` / 摘要槽位） |
| `coverage.required_entries` 任一项 / 计数 | **不允许** |
| `coverage.auditors` 的 status / records / version | **不允许** |
| `findings` 的规则、等级、位置、证据 | **不允许** |
| `result` 计数 / 原因数组 / 回执状态 | **不允许** |
| 两侧 `os_label` 相同 | **不允许**（没有第二环境） |
| 两侧读完的整件 sha 与 bundle 不同 | **不允许**（不是同一份字节） |
| 两侧 `verify.comparison` 不是 `match` | **不允许**（回执不可复现） |
| 两侧 Python **补丁版本**不同 | **不允许混用**：`manifest.reader.version` 在哈希覆盖内，补丁不同则 manifest 摘要必不同 → `mismatch`（§3.1）。workflow 因此把补丁钉死成同一个 |
| 用 skip / allow / 忽略 `reader.version` 让门变绿 | **不允许**（那是放宽 verify/compare 的口径，不是控制变量） |

本批同机演练实测：同 party 的 receipt / verify 在两个目录里**逐字节相同**
（`observed.receipt_bytes_equal` / `verify_bytes_equal` 四格全 `true`）——这是比「语义一致」
更强的观测值。CI 每次 run 的 `observed` 落在 `semantics.json` 里；它不作为失败判据
（理由见上表第 2 行），但任一格为 `false` 就是有东西越出了 `party` 范围，应当去查。

## 7. rejected 回执的口径：`verify match` ≠ `accepted`

`receipt verify` 的聚合退出码里 **0 = `comparison=match`**（契约 §6），而契约 §7 的
**0 = 验收通过**。这两个 0 不是同一个 0：

```text
comparison.status = match      ← 「被核回执被准确复现」
recompute.status  = rejected   ← 重算本身也认为该工件不通过
receipt.status    = rejected   ← 回执（准确）声明的就是没通过
exit_code         = 0          ← 只对「复现成功」负责
```

`caveat` job 把这条口径钉成可跑红的断言。做法：把 bundle 里 profile 的
`scope.required_entries[0].sha256` 改坏一位**到副本**（bundle 本身只读），然后：

1. `pack accept` 用这份 profile 验真实 wheel → 回执 `result.status=rejected`、
   `blocking_reasons=["required_entry_hash_mismatch"]`、rc1；
2. `receipt verify` 用同一份（被改坏的）profile 重读重跑这张回执 → `comparison=match`、
   `first_divergence=null`、`mismatch_count=0`、rc0；
3. 断言 `match` + rc0 **且** `recompute.status=rejected` + `receipt.result.status=rejected`，
   八条全过才算这一格绿。

结论一句话：**`match` 回答的是「这张回执是不是从这份字节和这份 profile 算出来的」，
不回答「工件能不能收」**。收货结论只看 `receipt.result.status` / `recompute.status`。

测试侧同口径锁在 `tests/test_r2_double_env.py`
（`test_caveat_locks_rejected_but_reproduced`、
`test_receipt_verify_never_reports_rejected_as_accepted`、
`test_accept_refuses_a_wheel_that_its_own_profile_rejects`）。

## 8. 本批实跑记录

本页随提交入库时 workflow 还未运行（run 只能由 push 触发），所以 **run id / URL / 逐 job
结论不写在本页**，而是记在**审计回执**里（那是唯一能保证与实跑同时刻的载体）：

| 记在哪 | 字段 |
|---|---|
| `R2-byteproof-R22a-done.json` | `double_env_run_id` / `double_env_url` / `double_env_jobs[]`（build、accept×2、compare、caveat 各自 conclusion） |
| 同上 | `ci_run_id` / `ci_url` / `ci_jobs[]`（既有 `ci.yml` 的 5/5） |
| 同上 | `wheel{filename,size,sha256}` / `receipts{sender_digest,receiver_digest,semantics_match}` / `rejected_caveat{...}` |

任何人（含下一棒）都能用下列命令重放这两次 run 的事实，不需要本机任何路径：

```console
$ gh run list --workflow=r2-double-env.yml --limit 3
$ gh run view <run-id> --json jobs --jq '.jobs[] | "\(.name) \(.conclusion)"'
$ gh run download <run-id> -n r2-compare -D <dir>     # semantics.json 的 first_divergence
$ gh run download <run-id> -n r2-caveat  -D <dir>     # caveat/summary.json 的八条断言
```

## 9. 本批**没有**覆盖的（不得外推）

1. **tar / tar.gz**：读取器仍只支持 wheel/zip；tar 工件在本批任何一侧都进不了
   `coverage=complete`（留 R2.2b）。
2. **其余核心器官**：profile 只钉 `artifact-drift` 一个适配器（`config-drift` 单包配置对
   在 R2.1c 已接通但本批未进 profile）；其余 4 个适配器仍缺（R2.2b/R2.1d+）。
3. **噪声矩阵**：本批 profile 的 `metadata_facts` / `budget` 都是 `[]`（零允许）。
   「同一 wheel 在两个环境里带不同元数据噪声、由 budget 放行」的矩阵未做（R2.2b）。
4. **单一交付 ID**：只有一个 `BP-R2-DOUBLE-001`、一份 profile、一份 wheel；
   没有多包/多 profile/第二工件。
5. **跨补丁版本互验未证明**：workflow 把 Python 补丁钉成同一个（§3.1），所以本批只回答
   「补丁相同 + OS 不同是否一致」；「补丁不同能否互验」没有测，也不宣称。
6. **不是安全结论**：`accepted` 只表示「按该 profile 的必需项与允许差通过」，
   不回答漏洞、许可证或运行时行为。
7. **wheel 不逐字节可复现**：不同 run 构建出的 wheel sha256 不同（zip 头带时刻）。
   本批的「同一份字节」由**单次构建 + artifact 分发**保证，不由构建可复现保证。
8. **两个 runner 是 GitHub 托管的干净环境**，不是「两台物理机」或「两个网络域」；
   它证明的是「离开本机仍然一致」，不证明供应链或网络隔离。

## 10. 本地复现（不代替 CI 结论）

harness 是**装配器**，不是独立验证器：回执与 verify 都由产品命令生成，脚本只负责
取数、逐槽对照和断言。本地跑得再绿，也不能写成「已双环境」——

```console
$ mkdir -p bundle/dist && python -m pip wheel --no-deps --no-build-isolation -w bundle/dist .
$ python -c "from byteproof.cli import main; raise SystemExit(main())" pack inspect \
    --artifact bundle/dist/*.whl --delivery-id BP-R2-DOUBLE-001 \
    --out bundle/artifacts --source-label local --build-command "local"
$ python tools/r2_double_env.py profile \
    --manifest bundle/artifacts/BP-R2-DOUBLE-001.manifest.json \
    --wheel bundle/dist/*.whl --out bundle/artifacts
$ python tools/r2_double_env.py accept --bundle bundle --out out --party sender --os-label local
$ python tools/r2_double_env.py accept --bundle bundle --out out --party receiver --os-label local
$ python tools/r2_double_env.py caveat --bundle bundle --out caveat-out
# compare 需要**两个不同标签**的侧；本机复制一份只会在 distinct_env_labels 上红
```

`compare` 在本机双目录上会红——这不是缺陷，是本批刻意保留的那道防线。
