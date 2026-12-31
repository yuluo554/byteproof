//! R2 artifact acceptance work flow: `pack inspect`, `pack accept`, `receipt verify`.
//!
//! STUB — not ported yet. The legacy implementation lives in
//! `src/byteproof/pack/{contract,reader,store,accept,verify,config_pair}.py`.

use organ_core::exit::{OrganError, EXIT_CONTRACT};
use organ_core::json::JsonValue;

pub struct InspectOutcome {
    pub manifest: JsonValue,
    pub exit_code: i32,
    pub final_name: String,
}

pub struct AcceptOutcome {
    pub receipt: JsonValue,
    pub exit_code: i32,
    pub digest: String,
    pub final_name: String,
}

pub struct VerifyOutcome {
    pub verify: JsonValue,
    pub exit_code: i32,
    pub final_name: String,
}

fn not_implemented() -> OrganError {
    OrganError::contract(
        "NotImplemented",
        "R2 workflow (pack/receipt) not ported yet",
    )
}

pub fn inspect_artifact(
    _artifact: &str,
    _delivery_id: &str,
    _out_dir: &str,
    _source_label: Option<&str>,
    _build_command: Option<&str>,
) -> Result<InspectOutcome, OrganError> {
    Err(not_implemented())
}

pub fn accept_and_write(
    _artifact: &str,
    _manifest: &str,
    _profile: &str,
    _out_dir: &str,
    _baseline: Option<&str>,
    _party: &str,
) -> Result<AcceptOutcome, OrganError> {
    Err(not_implemented())
}

pub fn verify_artifact(
    _artifact: &str,
    _manifest: &str,
    _profile: &str,
    _receipt: &str,
    _out_dir: &str,
    _party_id: &str,
) -> Result<VerifyOutcome, OrganError> {
    Err(not_implemented())
}

#[allow(dead_code)]
pub const R2_CONTRACT_EXIT: i32 = EXIT_CONTRACT;
