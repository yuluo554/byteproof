# organ-core (vendored)

- Source: `artifacts\rewrite\organ-core-rs\crates\organ-core` (Phase 0 shared organ framework for the yuluo554 Rust rewrites), 2026-12-31.
- Copied: `src/*.rs`, `Cargo.toml` (workspace-inherited fields), `LICENSE`.
- Deliberate changes: **none** except two clippy fixes in `src/ledger.rs`
  (`self.all.contains(&verdict)` / `self.blocking.contains(&verdict)` instead of
  `iter().any(...)`, needed for `cargo clippy -- -D warnings` on Rust 1.95).
  The framework's own test suite (`tests/golden/**`) is not vendored here; the
  byteproof golden regression lives in `crates/byteproof-core/tests/`.
