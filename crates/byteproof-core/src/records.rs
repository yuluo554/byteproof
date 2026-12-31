//! byteproof record construction helpers.
//!
//! Mirrors `byteproof.core.ledger.Record`:
//!
//! * `id = "<rule_id>@<path>"` (empty path -> `-`);
//! * JSON key order `id, rule_id, verdict, message, basis_ref, path, evidence`;
//! * §4.2 downgrade: a rule reference without a (non-blank) version forces the
//!   verdict to `info` and appends the missing-version note to the message.

use organ_core::basis::{Basis, RuleRef};
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;

pub const ERROR: &str = "error";
pub const WARN: &str = "warn";
pub const INFO: &str = "info";

/// Evidence / object pairs helper: `ev(vec![("k", JsonValue::Int(1))])`.
pub fn ev(pairs: Vec<(&str, JsonValue)>) -> Vec<(String, JsonValue)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// Build a byteproof record from an already-resolved rule reference.
pub fn make_record(
    rule: RuleRef,
    verdict: &str,
    message: &str,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Record {
    let mut verdict_s = verdict.to_string();
    let mut message_s = message.to_string();
    if !rule.complete() {
        let note = format!(
            "（依据缺版本：rule_id={} 无 rule_version，按契约降级为 info）",
            rule.rule_id
        );
        verdict_s = INFO.to_string();
        message_s = format!("{} {}", message_s, note).trim().to_string();
    }
    Record::new("rule_id", rule.rule_id.clone(), verdict_s, message_s)
        .id_suffix(if path.is_empty() { "-" } else { path })
        .rule_basis(&rule)
        .extra("path", JsonValue::str(path.to_string()))
        .evidence_entries(evidence)
}

/// `Record(rule_id=..., basis=basis.ref(rule_id), verdict=..., message=..., path=..., evidence=...)`.
///
/// Rule lookup failures surface as `RuleMissing` (exit code 3), exactly like
/// the legacy `Basis.ref`.
pub fn rec(
    basis: &Basis,
    rule_id: &str,
    verdict: &str,
    message: &str,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<Record, OrganError> {
    let rule = basis.rule_ref(rule_id)?;
    Ok(make_record(rule, verdict, message, path, evidence))
}
