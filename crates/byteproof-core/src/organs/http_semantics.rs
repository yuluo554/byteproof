//! Organ `http-semantics` (stub — not ported yet).
//!
//! Port the legacy Python organ `src/byteproof/auditors/http_semantics/` here.
//! Engine entry point: `evaluate(subject, basis) -> Result<Vec<Record>, OrganError>`.

use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;

pub fn evaluate(_subject: &JsonValue, _basis: &Basis) -> Result<Vec<Record>, OrganError> {
    Err(OrganError::contract(
        "NotImplemented",
        "http-semantics: not ported yet",
    ))
}
