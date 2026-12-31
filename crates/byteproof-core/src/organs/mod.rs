//! The 15 active organs of byteproof.
//!
//! Every organ module exposes exactly one engine entry point:
//!
//! ```ignore
//! pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError>
//! ```
//!
//! Organs are pure: no filesystem, no clock, no environment, no network.
//! Validation failures are `OrganError::value_error(..)` (exit 2), contract
//! breaches are `OrganError::contract_error(..)` / `rule_missing(..)` (exit 3).

pub mod artifact_drift;
pub mod cert_ledger;
pub mod config_drift;
pub mod contract_drift;
pub mod depcheck_live;
pub mod http_semantics;
pub mod image_oracle;
pub mod media_trace;
pub mod media_type_check;
pub mod merge_fidelity;
pub mod mojibake_forensics;
pub mod sqltrace;
pub mod subset_audit;
pub mod testdeck;
pub mod version_audit;

use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;
use organ_core::registry::EvaluateFn;

fn not_implemented(_subject: &JsonValue, _basis: &Basis) -> Result<Vec<Record>, OrganError> {
    Err(OrganError::contract(
        "NotImplemented",
        "this organ has not been ported yet",
    ))
}

/// Slug -> evaluator function pointer (explicit, no dynamic discovery).
pub fn evaluate_for(slug: &str) -> EvaluateFn {
    match slug {
        "artifact-drift" => artifact_drift::evaluate,
        "cert-ledger" => cert_ledger::evaluate,
        "config-drift" => config_drift::evaluate,
        "contract-drift" => contract_drift::evaluate,
        "depcheck-live" => depcheck_live::evaluate,
        "http-semantics" => http_semantics::evaluate,
        "image-oracle" => image_oracle::evaluate,
        "media-trace" => media_trace::evaluate,
        "media-type-check" => media_type_check::evaluate,
        "merge-fidelity" => merge_fidelity::evaluate,
        "mojibake-forensics" => mojibake_forensics::evaluate,
        "sqltrace" => sqltrace::evaluate,
        "subset-audit" => subset_audit::evaluate,
        "testdeck" => testdeck::evaluate,
        "version-audit" => version_audit::evaluate,
        _ => not_implemented,
    }
}
