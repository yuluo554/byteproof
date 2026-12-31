# Benchmark report: byteproof

三口径：cold（新进程）/ inproc（进程内单次调用）/ pure（仅器官计算）。倍数列 = python 中位 / rust 中位。

## cold & inproc

| case | python cold med ms | rust cold med ms | cold × | python inproc med ms | rust inproc med ms | inproc × | py peak MB | rs peak MB |
|---|---|---|---|---|---|---|---|---|
| list --json | 163.529 | 35.421 | 4.62 | 0.7037 | 0.0148 | 47.55 | 27.32 | 4.79 |
| check contract-drift --json | 170.062 | 84.454 | 2.01 | 1.0447 | 0.0615 | 16.99 | 27.3 | 5.13 |
| check mojibake-forensics --json | 216.03 | 82.768 | 2.61 | 25.2336 | 0.3872 | 65.17 | 29.29 | 6.36 |
| check version-audit --json | 164.463 | 80.704 | 2.04 | 1.8322 | 0.1991 | 9.2 | 27.32 | 7.36 |
| check contract-drift (text) | 188.17 | 81.374 | 2.31 | 1.9097 | 0.1396 | 13.68 | 27.35 | 5.11 |

## pure compute (pack.evaluate only)

| pure case | n | python med ms | rust med ms | × |
|---|---|---|---|---|
| mojibake-forensics evaluate (sample, 3 chars) | 30 | 23.8132 | 0.1638 | 145.38 |
| mojibake-forensics evaluate (generated mojibake-1kb.json) | 10 | 795.8519 | 3.5297 | 225.47 |
| mojibake-forensics evaluate (generated mojibake-8kb.json) | 10 | 6084.0093 | 27.2736 | 223.07 |
| mojibake-forensics evaluate (generated mojibake-50kb.json) | 10 | 36409.4755 | 206.9565 | 175.93 |
| artifact-drift evaluate (sample) | 1000 | 0.043 | 0.0168 | 2.56 |
| cert-ledger evaluate (sample) | 1000 | 0.0795 | 0.0441 | 1.8 |
| config-drift evaluate (sample) | 1000 | 0.0174 | 0.0047 | 3.7 |
| contract-drift evaluate (sample) | 1000 | 0.0096 | 0.0037 | 2.59 |
| depcheck-live evaluate (sample) | 1000 | 0.1163 | 0.1104 | 1.05 |
| http-semantics evaluate (sample) | 1000 | 0.0132 | 0.0028 | 4.71 |
| image-oracle evaluate (sample) | 1000 | 0.0042 | 0.0018 | 2.33 |
| media-trace evaluate (sample) | 1000 | 0.0089 | 0.0016 | 5.56 |
| media-type-check evaluate (sample) | 1000 | 0.0103 | 0.0026 | 3.96 |
| merge-fidelity evaluate (sample) | 1000 | 0.0367 | 0.0129 | 2.84 |
| sqltrace evaluate (sample) | 1000 | 0.0498 | 0.0127 | 3.92 |
| subset-audit evaluate (sample) | 1000 | 0.0281 | 0.0112 | 2.51 |
| testdeck evaluate (sample) | 1000 | 0.1986 | 0.044 | 4.51 |
| version-audit evaluate (sample) | 1000 | 0.3423 | 0.0923 | 3.71 |

## spawn floor (Windows process creation)

| process | n | min ms | median ms | peak WS MB |
|---|---|---|---|---|
| python_noop | 20 | 27.47 | 33.45 | 12.05 |
| python_import_json | 20 | 46.58 | 62.26 | 16.55 |
| node_noop | 20 | 71.6 | 81.68 | 33.9 |
| rust_list | 30 | 9.6 | 18.09 | 4.86 |
| cmd_noop | 20 | 16.34 | 19.03 | 5.41 |

## notes

- 冷启动口径：每次新进程（subprocess.Popen），1 次预热 + n 次，取 min/median/max，PeakWorkingSet 由 psapi.GetProcessMemoryInfo 取得（沿用 baselines/measure.py）。
- 进程内口径：Python 导入 CLI 模块后循环调用 main(argv)、stdout 重定向到 devnull；Rust 循环调用进程内入口写入内存 sink（不含进程创建）；n 次取中位（沿用 baselines/inproc_rules.py）。
- 纯计算口径：只调用 pack.evaluate(subject, basis)，输入 JSON 预先读入；Python/Rust 各自 n 次取中位（沿用 baselines/inproc_pure.py）。
- 倍数列 = python 中位耗时 / rust 中位耗时（>1 表示 Rust 更快）。
- Windows 进程创建地板（harness/reference/spawn_floors.json，Phase-1 实测）：Rust 极小二进制冷启动 min 9.60 / 中位 18.09 ms（峰值 WS 4.86 MB）；python -c pass min 27.47 / 中位 33.45 ms；python -c 'import json,argparse,hashlib,re,unicodedata' min 46.58 / 中位 62.26 ms；cmd /c echo min 16.34 / 中位 19.03 ms。因此 CLI 冷启动端到端最多约 8–15×（Python→Rust），不能把解释器启动包装成算法 100×。
