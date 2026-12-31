//! Organ `cert-ledger` (stub — not ported yet).
//!
//! Port the legacy Python organ `src/byteproof/auditors/cert_ledger/` here.
//! Engine entry point: `evaluate(subject, basis) -> Result<Vec<Record>, OrganError>`.

use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;

pub fn evaluate(_subject: &JsonValue, _basis: &Basis) -> Result<Vec<Record>, OrganError> {
    Err(OrganError::contract("NotImplemented", "cert-ledger: not ported yet"))
}
