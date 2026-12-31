#!/usr/bin/env pwsh
# Differential harness wrapper (Python legacy CLI vs Rust CLI, byte for byte).
#
#   pwsh harness/diff_harness.ps1 --config harness/cases/speccalc-smoke.json `
#        --json results/diff-speccalc-smoke.json --md results/diff-speccalc-smoke.md
#
# All arguments are forwarded to diff_harness.py. Exit code 0 = every case
# matches, 1 = at least one difference, 2 = harness error.
$ErrorActionPreference = "Stop"
$script = Join-Path $PSScriptRoot "diff_harness.py"
& python $script @args
exit $LASTEXITCODE
