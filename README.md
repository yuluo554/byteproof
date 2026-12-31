# byteproof

字节层缺陷取证引擎：给定工件与规则包，输出每条都挂 `rule_id + rule_version` 的可复算缺陷账本；不能唯一归因时如实说不能。

[![CI](https://github.com/yuluo554/byteproof/actions/workflows/ci.yml/badge.svg)](https://github.com/yuluo554/byteproof/actions/workflows/ci.yml) · [![rust](https://github.com/yuluo554/byteproof/actions/workflows/rust.yml/badge.svg)](https://github.com/yuluo554/byteproof/actions/workflows/rust.yml) · **Rust 实现**（旧 Python 实现在 `legacy` 分支）· MIT

> **状态**：自 v0.2.0 起，`byteproof` 是 **Rust 全量重写**（`byteproof-core` 库 + `byteproof` 单二进制，15 个器官 + `pack`/`receipt` R2 流程 + `list`/`check` CLI）。
> 旧 Python 实现（逐字节等价的 oracle）完整保留在 [`legacy` 分支](https://github.com/yuluo554/byteproof/tree/legacy)，main 上不再需要 Python 运行时。

## 30 秒上手（Rust 版）

```bash
cargo build --release                       # 产物 target/release/byteproof(.exe)
target/release/byteproof list
target/release/byteproof check artifact-drift --input samples/artifact-drift.minimal.json
target/release/byteproof check artifact-drift --input samples/artifact-drift.minimal.json --json
```

退出码：`0` 无阻断 / `1` 有阻断或交付不通过 / `2` 输入不合法 / `3` 契约违约。`--input -` 读 stdin。
输出（JSON / 文本）、错误文案、退出码与 Python 旧版**逐字节一致**（见「行为等价」）。

## 从 Python 版迁移

| 旧 | 新（Rust） |
|---|---|
| `byteproof list` / `list --json` | 同参数，`byteproof list [--json]` |
| `byteproof check <slug> --input <f\|-> [--basis <f>] [--json]` | 同参数 |
| `byteproof pack inspect\|accept …`、`byteproof receipt verify …` | 同参数 |
| `python -m byteproof.cli …` | 不再需要；用 `byteproof` 二进制（或 `cargo run --release -- …`） |
| `python -m errcode_atlas …`（旧包模块入口） | 不迁（默认值：legacy 分支保留，主线上退役） |
| 导入库 `from byteproof.auditors…` | `byteproof-core`：`byteproof_core::organs::<snake>::evaluate(&subject, &basis)` |
| `src/byteproof/data/<slug>.basis.json`（随包规则包） | `crates/byteproof-core/data/<slug>.basis.json`（逐字节相同，编译期内嵌） |

- 随包规则包与阈值包**逐字节冻结**：`python tools/check_data_sha256.py` 对撞 sha256（`crates/byteproof-core/data/MANIFEST.sha256`），并断言 `crates/byteproof-core/data/*.basis.json` 与 `src/byteproof/data/*.basis.json` 字节相同。
- 旧版的行为规格测试（`tests/`，Python）原样保留在 main 与 legacy 分支，CI 的 `legacy-python` job 继续跑它们。
- 逐步映射与契约见 [docs/migration.md](docs/migration.md)、[docs/contracts.md](docs/contracts.md)、[docs/boundaries.md](docs/boundaries.md)；移植手册见 [docs/PORTING.md](docs/PORTING.md)。

## Rust 工作区

```text
Cargo.toml                    workspace（crates/organ-core、byteproof-core、byteproof-cli）
crates/organ-core/            共享器官框架（零第三方依赖：有序 JSON + 确定性写出器、账本、退出码、basis、CLI 辅助）
crates/byteproof-core/
  src/organs/*.rs             15 个器官（每个一个模块，evaluate(subject, basis) -> Vec<Record>）
  src/records.rs              记录构造（id = rule_id@path、键序、依据缺版本降级 info）
  src/registry.rs             唯一显式注册表（元数据来自冻结的 list --json）
  src/r2.rs                   pack inspect/accept + receipt verify（R2 工件验收）
  src/cli.rs                  list / check / pack / receipt
  data/                       内嵌冻结数据（15 份规则包 + packs.json + MANIFEST.sha256）
  tests/golden/               15 器官 check --json 的 legacy 真实 stdout（golden 回归）
crates/byteproof-cli/         bin `byteproof`
samples/                      15 个最小样例（与 legacy 同名同内容）
corpus/<slug>/                差分语料（从 legacy pytest 套件采集的 subject + 自造边界用例）
harness/                      diff_harness.py / check_organ.py / bench_harness.py / 配置生成器
bench/results/                基准与差分产物（JSON + Markdown）
src/byteproof/                旧 Python 实现（仍在 main，供 legacy-python CI 与 oracle 对照）
```

常用命令：

```bash
cargo test --workspace                                  # golden 回归 + 契约测试
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
python tools/check_data_sha256.py                      # 数据包冻结对撞
python harness/gen_diff_config.py                      # 生成 aggregate 差分配置（harness/cases/byteproof-diff.json）
python harness/diff_harness.py --config harness/cases/byteproof-diff.json --md bench/results/diff.md
python harness/check_organ.py <slug>                   # 单器官差分（samples + corpus，json/text/stdin）
python harness/gen_corpus.py <slug>                    # 用 legacy pytest 现场采集更多 subject
python harness/gen_bench_config.py                     # 生成三口径基准配置
python harness/bench_harness.py --config harness/cases/byteproof-bench.json --md bench/results/bench.md
```

## 行为等价（差分测试）

**口径**：同一输入、同一参数下，Python legacy CLI 与 Rust CLI 的 stdout 字节、stderr 字节、退出码三者完全一致（`harness/diff_harness.py` / `harness/check_organ.py`，逐字节比较）。

- 语料三层：
  1. `samples/` 15 个最小样例（`--json` / 文本 / stdin 三形态）；
  2. `corpus/<slug>/`：由 `harness/gen_corpus.py` 用 legacy pytest 套件**现场采集**的 subject（`evaluate` 的真实入参，含合法与非法输入），加手工边界用例；
  3. `crates/byteproof-core/tests/golden/`：15 器官 `check --json` 的 legacy 真实 stdout（golden）。
- 结果（本机实测）：`harness/diff_harness.py` **684/684 逐字节一致**（0 fail / 0 error，见 [bench/results/diff.md](bench/results/diff.md)）；R2 工件验收专用差分 `harness/check_r2.py` **58/58 通过**（含 `.staging/` 与所有写出文件的逐字节比对）。
- 差异登记：本轮无行为差异；仅 CLI 层的 `--help` / `argparse` 用法文本与参数错误多行文案属于框架层统一为单行的已知偏差，不纳入逐字节用例集（见 [docs/PORTING.md](docs/PORTING.md) §8）。
- 已知且已登记的偏差：仅 CLI 层的 `--help` / `argparse` 用法文本与参数错误多行文案（框架层统一为单行，见 `docs/PORTING.md` §8）；不影响任何数据输出。

## 实测基准（cold / inproc / pure 三口径）

**100× 目标达标（`mojibake-forensics` 纯计算）**：Python 旧版基线 21.2 ms，目标 ≤0.212 ms；本机 Rust release 实测 **0.1638 ms**（同机 Python 23.8132 ms → **145.38×**；按 21.2 ms 基线折算 **129×**）。生成语料 1 KB / 8 KB / 50 KB 分别为 **225.47× / 223.07× / 175.93×**。其他器官与冷启动未达 100×，原因如实列在表后。完整原始报告见 [bench/results/bench.md](bench/results/bench.md) 与 [bench/results/bench.json](bench/results/bench.json)。

| case | python cold ms | rust cold ms | cold × | python inproc ms | rust inproc ms | inproc × | py peak MB | rs peak MB |
|---|---|---|---|---|---|---|---|---|
| list --json | 163.529 | 35.421 | 4.62 | 0.7037 | 0.0148 | 47.55 | 27.32 | 4.79 |
| check contract-drift --json | 170.062 | 84.454 | 2.01 | 1.0447 | 0.0615 | 16.99 | 27.30 | 5.13 |
| check mojibake-forensics --json | 216.030 | 82.768 | 2.61 | 25.2336 | 0.3872 | 65.17 | 29.29 | 6.36 |
| check version-audit --json | 164.463 | 80.704 | 2.04 | 1.8322 | 0.1991 | 9.20 | 27.32 | 7.36 |
| check contract-drift (text) | 188.170 | 81.374 | 2.31 | 1.9097 | 0.1396 | 13.68 | 27.35 | 5.11 |

**纯计算口径（`pack.evaluate`，仅器官计算，输入预解析）**：

| pure case | n | python med ms | rust med ms | × |
|---|---|---|---|---|
| mojibake-forensics evaluate (sample, 3 chars) | 30 | 23.8132 | 0.1638 | **145.38** |
| mojibake-forensics evaluate (generated 1 KB) | 10 | 795.8519 | 3.5297 | **225.47** |
| mojibake-forensics evaluate (generated 8 KB) | 10 | 6084.0093 | 27.2736 | **223.07** |
| mojibake-forensics evaluate (generated 50 KB) | 10 | 36409.4755 | 206.9565 | **175.93** |
| artifact-drift evaluate (sample) | 1000 | 0.0430 | 0.0168 | 2.56 |
| cert-ledger evaluate (sample) | 1000 | 0.0795 | 0.0441 | 1.80 |
| config-drift evaluate (sample) | 1000 | 0.0174 | 0.0047 | 3.70 |
| contract-drift evaluate (sample) | 1000 | 0.0096 | 0.0037 | 2.59 |
| depcheck-live evaluate (sample) | 1000 | 0.1163 | 0.1104 | 1.05 |
| http-semantics evaluate (sample) | 1000 | 0.0132 | 0.0028 | 4.71 |
| image-oracle evaluate (sample) | 1000 | 0.0042 | 0.0018 | 2.33 |
| media-trace evaluate (sample) | 1000 | 0.0089 | 0.0016 | 5.56 |
| media-type-check evaluate (sample) | 1000 | 0.0103 | 0.0026 | 3.96 |
| merge-fidelity evaluate (sample) | 1000 | 0.0367 | 0.0129 | 2.84 |
| sqltrace evaluate (sample) | 1000 | 0.0498 | 0.0127 | 3.92 |
| subset-audit evaluate (sample) | 1000 | 0.0281 | 0.0112 | 2.51 |
| testdeck evaluate (sample) | 1000 | 0.1986 | 0.0440 | 4.51 |
| version-audit evaluate (sample) | 1000 | 0.3423 | 0.0923 | 3.71 |

**为什么只有 mojibake 达到 100×**：该器官在 Python 侧做穷举编解码链逐字复算（3 字符即 21.2 ms、50 KB 达 36.4 s），是真正的计算密集路径；Rust 以预生成静态表 + 零分配编码循环替代，量级差 145–225×。其余 14 个器官的最小样例本身只有 4–342 µs，Python 已是薄规则求值，没有数量级算法差（1.05–5.56×）。冷启动端到端 2.01–4.62× 受 Windows 进程创建物理地板限制（Rust 极小二进制中位 18.09 ms / 峰值 4.86 MB；`python -c pass` 33.45 ms / 12.05 MB，见 `harness/reference/spawn_floors.json`），不能把解释器启动包装成算法 100×。倍数列 = Python 中位 / Rust 中位；三口径定义见 `bench/results/bench.md`。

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
| `byteproof --version` | `byteproof 0.1.0.dev0`（与 legacy 一致） |

## 产物示例

```console
$ byteproof check artifact-drift --input samples/artifact-drift.minimal.json
byteproof :: artifact-drift 1 :: artifact-drift.minimal.json
[info] drift-cause — 最小原因集：空集（完全一致）；残留字节：0 :: <tree> (drift-cause@1)
合计 1 条，阻断 0 条（error=0 warn=0 info=1）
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
