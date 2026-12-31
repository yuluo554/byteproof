//! R2 artifact acceptance work flow: `pack inspect`, `pack accept`, `receipt verify`.
//!
//! 1:1 port of the legacy `src/byteproof/pack/{contract,reader,store,accept,verify,config_pair}.py`
//! modules (plus a minimal read-only ZIP reader standing in for `python-zipfile`).

pub mod accept;
pub mod config_pair;
pub mod contract;
mod jsonx;
pub mod reader;
pub mod store;
pub mod verify;
mod zip;

pub use accept::{accept_and_write, inspect_artifact, AcceptOutcome, InspectOutcome};
pub use verify::{verify_artifact, VerifyOutcome};

/// Contract exit code visible to readers of this module.
#[allow(dead_code)]
pub const R2_CONTRACT_EXIT: i32 = organ_core::exit::EXIT_CONTRACT;
