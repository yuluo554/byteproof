//! byteproof-core — Rust rewrite of the byteproof deterministic rule engine.
//!
//! Layout mirrors the legacy Python package (R3.3 organ architecture):
//!
//! * [`organs`] — the 15 active organs, one module each. An organ is a pure
//!   function `evaluate(subject, basis) -> Result<Vec<Record>, OrganError>`; it
//!   never touches the filesystem, network, clock or environment.
//! * [`registry`] — the single explicit registry (frozen legacy `list --json`
//!   manifest in `data/packs.json`, evaluators wired by slug).
//! * [`records`] — byteproof record construction (id rule, key order, §4.2
//!   downgrade when a rule has no version).
//! * [`r2`] — R2 artifact acceptance work flow (`pack inspect|accept`,
//!   `receipt verify`).
//! * [`cli`] — `list` / `check` / `pack` / `receipt` command surface.

pub mod cli;
pub mod data;
pub mod organs;
pub mod r2;
pub mod records;
pub mod registry;

pub const PRODUCT: &str = "byteproof";
/// `byteproof.__version__` in the legacy repo (what `--version` prints).
pub const PRODUCT_VERSION: &str = "0.1.0.dev0";
