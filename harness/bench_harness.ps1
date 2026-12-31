#!/usr/bin/env pwsh
# Benchmark harness wrapper (cold / inproc / pure; baseline vs rust vs speed-up).
#
#   pwsh harness/bench_harness.ps1 --config harness/cases/speccalc-smoke-bench.json `
#        --json results/bench-speccalc-smoke.json --md results/bench-speccalc-smoke.md
#
# All arguments are forwarded to bench_harness.py.
$ErrorActionPreference = "Stop"
$script = Join-Path $PSScriptRoot "bench_harness.py"
& python $script @args
exit $LASTEXITCODE
