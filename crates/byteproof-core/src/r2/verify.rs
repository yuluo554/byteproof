//! `receipt verify` (port of `byteproof/pack/verify.py`): second-side reread,
//! recompute, and first-divergence comparison against the receipt under review.

use super::accept::accept_core;
use super::contract::{self, breach, g, input, is_valid_delivery_id};
use super::jsonx::{canonical_json, py_eq, serialize};
use super::reader::{self, Limits};
use super::store;
use crate::PRODUCT_VERSION;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, JsonValue};

pub struct VerifyOutcome {
    pub verify: JsonValue,
    pub exit_code: i32,
    pub final_name: String,
}

const DIAGNOSTIC_KEY: &str = "staged_only";
const ABSENT: &str = "<absent>";

static NULLV: JsonValue = JsonValue::Null;

fn scalar(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Int(_)
        | JsonValue::BigInt(_)
        | JsonValue::Str(_) => value.clone(),
        other => {
            let text = canonical_json(other);
            let chars: Vec<char> = text.chars().collect();
            if chars.len() <= 512 {
                JsonValue::str(text)
            } else {
                let head: String = chars[..509].iter().collect();
                JsonValue::str(format!("{}...", head))
            }
        }
    }
}

struct Ledger {
    divergences: Vec<JsonValue>,
    index: u32,
}

impl Ledger {
    fn new() -> Ledger {
        Ledger {
            divergences: Vec::new(),
            index: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn slot(
        &mut self,
        kind: &str,
        left: &JsonValue,
        right: &JsonValue,
        field: Option<&str>,
        path: Option<&str>,
        entry_id: Option<&str>,
        differs: Option<bool>,
    ) {
        let index = self.index;
        self.index += 1;
        let is_diff = match differs {
            Some(flag) => flag,
            None => !py_eq(left, right),
        };
        if !is_diff {
            return;
        }
        let mut pairs: Vec<(String, JsonValue)> = vec![
            ("kind".to_string(), JsonValue::str(kind)),
            ("sequence".to_string(), JsonValue::Int(index as i64)),
            ("left_value".to_string(), scalar(left)),
            ("right_value".to_string(), scalar(right)),
        ];
        if let Some(value) = path {
            pairs.push(("path".to_string(), JsonValue::str(value)));
        }
        if let Some(value) = entry_id {
            pairs.push(("entry_id".to_string(), JsonValue::str(value)));
        }
        if let Some(value) = field {
            pairs.push(("field".to_string(), JsonValue::str(value)));
        }
        self.divergences.push(JsonValue::Object(pairs));
    }

    fn first(&self) -> JsonValue {
        self.divergences
            .first()
            .cloned()
            .unwrap_or(JsonValue::Null)
    }

    fn count(&self) -> usize {
        self.divergences.len()
    }
}

fn sorted_paths(a: &[(String, &JsonValue)], b: &[(String, &JsonValue)]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for (key, _) in a.iter().chain(b.iter()) {
        if !keys.iter().any(|k| k == key) {
            keys.push(key.clone());
        }
    }
    keys.sort_by(|x, y| x.as_bytes().cmp(y.as_bytes()));
    keys
}

fn entry_rows(receipt: &JsonValue) -> Vec<(String, &JsonValue)> {
    g(g(receipt, "coverage"), "required_entries")
        .as_array()
        .unwrap_or(&[])
        .iter()
        .map(|row| (g(row, "path").as_str().unwrap_or("").to_string(), row))
        .collect()
}

fn auditor_rows(receipt: &JsonValue) -> Vec<(String, &JsonValue)> {
    g(g(receipt, "coverage"), "auditors")
        .as_array()
        .unwrap_or(&[])
        .iter()
        .map(|row| (g(row, "organ").as_str().unwrap_or("").to_string(), row))
        .collect()
}

fn finding_key(finding: &JsonValue) -> (String, String, String) {
    let location = match finding.get("location") {
        Some(value) if value.truthy() => value,
        _ => &NULLV,
    };
    let path = location
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let rule_id = finding
        .get("rule_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let finding_id = finding
        .get("finding_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    (path, rule_id, finding_id)
}

fn compare_artifact(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let left = g(g(claimed, "identity"), "artifact");
    let right = g(g(recomputed, "identity"), "artifact");
    ledger.slot(
        "artifact_sha256",
        g(left, "sha256"),
        g(right, "sha256"),
        Some("identity.artifact.sha256"),
        None,
        None,
        None,
    );
    ledger.slot(
        "field",
        g(left, "filename"),
        g(right, "filename"),
        Some("identity.artifact.filename"),
        None,
        None,
        None,
    );
    ledger.slot(
        "field",
        g(left, "format"),
        g(right, "format"),
        Some("identity.artifact.format"),
        None,
        None,
        None,
    );
    ledger.slot(
        "field",
        g(left, "size_bytes"),
        g(right, "size_bytes"),
        Some("identity.artifact.size_bytes"),
        None,
        None,
        None,
    );
}

fn compare_entries(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let claimed_rows = entry_rows(claimed);
    let replaced_rows = entry_rows(recomputed);
    for path in sorted_paths(&claimed_rows, &replaced_rows) {
        let left = claimed_rows
            .iter()
            .find(|(p, _)| p == &path)
            .map(|(_, row)| *row);
        let right = replaced_rows
            .iter()
            .find(|(p, _)| p == &path)
            .map(|(_, row)| *row);
        if left.is_none() || right.is_none() {
            let lvalue = JsonValue::str(if left.is_none() { ABSENT } else { "present" });
            let rvalue = JsonValue::str(if right.is_none() { ABSENT } else { "present" });
            ledger.slot(
                "coverage",
                &lvalue,
                &rvalue,
                Some("coverage.required_entries"),
                Some(&path),
                None,
                Some(true),
            );
            continue;
        }
        let left = left.unwrap();
        let right = right.unwrap();
        for key in ["expected_sha256", "observed_sha256"] {
            ledger.slot(
                "entry_hash",
                g(left, key),
                g(right, key),
                Some(&format!("coverage.required_entries.{}", key)),
                Some(&path),
                None,
                None,
            );
        }
        ledger.slot(
            "coverage",
            g(left, "status"),
            g(right, "status"),
            Some("coverage.required_entries.status"),
            Some(&path),
            None,
            None,
        );
    }
}

fn compare_auditors(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let claimed_rows = auditor_rows(claimed);
    let replaced_rows = auditor_rows(recomputed);
    for organ in sorted_paths(&claimed_rows, &replaced_rows) {
        let left = claimed_rows
            .iter()
            .find(|(p, _)| p == &organ)
            .map(|(_, row)| *row);
        let right = replaced_rows
            .iter()
            .find(|(p, _)| p == &organ)
            .map(|(_, row)| *row);
        if left.is_none() || right.is_none() {
            let lvalue = JsonValue::str(if left.is_none() { ABSENT } else { "present" });
            let rvalue = JsonValue::str(if right.is_none() { ABSENT } else { "present" });
            ledger.slot(
                "coverage",
                &lvalue,
                &rvalue,
                Some("coverage.auditors"),
                Some(&organ),
                None,
                Some(true),
            );
            continue;
        }
        let left = left.unwrap();
        let right = right.unwrap();
        ledger.slot(
            "coverage",
            g(left, "status"),
            g(right, "status"),
            Some("coverage.auditors.status"),
            Some(&organ),
            None,
            None,
        );
        ledger.slot(
            "coverage",
            g(left, "records"),
            g(right, "records"),
            Some("coverage.auditors.records"),
            Some(&organ),
            None,
            None,
        );
        ledger.slot(
            "coverage",
            g(left, "version"),
            g(right, "version"),
            Some("coverage.auditors.version"),
            Some(&organ),
            None,
            None,
        );
    }
    ledger.slot(
        "coverage",
        g(g(claimed, "coverage"), "manifest_status"),
        g(g(recomputed, "coverage"), "manifest_status"),
        Some("coverage.manifest_status"),
        None,
        None,
        None,
    );
    for key in [
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    ] {
        ledger.slot(
            "coverage",
            g(g(g(claimed, "coverage"), "summary"), key),
            g(g(g(recomputed, "coverage"), "summary"), key),
            Some(&format!("coverage.summary.{}", key)),
            None,
            None,
            None,
        );
    }
}

fn compare_findings(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let mut left_rows: Vec<&JsonValue> = g(claimed, "findings")
        .as_array()
        .unwrap_or(&[])
        .iter()
        .collect();
    let mut right_rows: Vec<&JsonValue> = g(recomputed, "findings")
        .as_array()
        .unwrap_or(&[])
        .iter()
        .collect();
    left_rows.sort_by(|a, b| finding_key(a).cmp(&finding_key(b)));
    right_rows.sort_by(|a, b| finding_key(a).cmp(&finding_key(b)));
    let length = left_rows.len().max(right_rows.len());
    for index in 0..length {
        let left = left_rows.get(index).copied();
        let right = right_rows.get(index).copied();
        if left.is_none() || right.is_none() {
            let available = left.or(right).unwrap_or(&NULLV);
            let (path, _rule, finding_id) = finding_key(available);
            let lvalue = match left {
                Some(_) => JsonValue::str(finding_id.clone()),
                None => JsonValue::Null,
            };
            let rvalue = match right {
                Some(_) => JsonValue::str(finding_id.clone()),
                None => JsonValue::Null,
            };
            let path_opt = if path.is_empty() {
                None
            } else {
                Some(path.as_str())
            };
            ledger.slot(
                "finding",
                &lvalue,
                &rvalue,
                Some("findings"),
                path_opt,
                None,
                Some(true),
            );
            continue;
        }
        let left = left.unwrap();
        let right = right.unwrap();
        let left_key = finding_key(left);
        let right_key = finding_key(right);
        if left_key != right_key {
            let path_opt = if left_key.0.is_empty() {
                None
            } else {
                Some(left_key.0.as_str())
            };
            ledger.slot(
                "finding",
                &JsonValue::str(left_key.2.clone()),
                &JsonValue::str(right_key.2.clone()),
                Some("findings.finding_id"),
                path_opt,
                None,
                None,
            );
            continue;
        }
        let location = match left.get("location") {
            Some(value) if value.truthy() => value,
            _ => &NULLV,
        };
        let entry_id = location.get("entry_id").and_then(|v| v.as_str());
        let path_opt = if left_key.0.is_empty() {
            None
        } else {
            Some(left_key.0.as_str())
        };
        for key in ["severity", "blocking", "organ", "rule_id", "location", "evidence"] {
            let lvalue = left.get(key).unwrap_or(&NULLV);
            let rvalue = right.get(key).unwrap_or(&NULLV);
            ledger.slot(
                "finding",
                lvalue,
                rvalue,
                Some(&format!("findings.{}", key)),
                path_opt,
                entry_id,
                None,
            );
        }
    }
}

fn joined(value: &JsonValue) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(organ_core::json::py_str)
                .collect::<Vec<String>>()
                .join(",")
        })
        .unwrap_or_default()
}

fn compare_result(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let left = g(claimed, "result");
    let right = g(recomputed, "result");
    for key in ["error_count", "warn_count", "info_count", "blocking_count"] {
        ledger.slot(
            "field",
            g(left, key),
            g(right, key),
            Some(&format!("result.{}", key)),
            None,
            None,
            None,
        );
    }
    for key in ["blocking_reasons", "incomplete_reasons"] {
        let lvalue = JsonValue::str(joined(g(left, key)));
        let rvalue = JsonValue::str(joined(g(right, key)));
        ledger.slot(
            "field",
            &lvalue,
            &rvalue,
            Some(&format!("result.{}", key)),
            None,
            None,
            None,
        );
    }
    ledger.slot(
        "status",
        g(claimed, "status"),
        g(recomputed, "status"),
        Some("receipt.status"),
        None,
        None,
        None,
    );
}

fn compare_inputs(
    ledger: &mut Ledger,
    claimed: &JsonValue,
    reread: &JsonValue,
    profile_sha256: &str,
) {
    ledger.slot(
        "field",
        g(g(g(claimed, "identity"), "profile"), "sha256"),
        &JsonValue::str(profile_sha256),
        Some("identity.profile.sha256"),
        None,
        None,
        None,
    );
    ledger.slot(
        "field",
        g(g(g(claimed, "identity"), "manifest"), "sha256"),
        g(reread, "claimed_manifest_sha256"),
        Some("identity.manifest.sha256"),
        None,
        None,
        None,
    );
    let manifest_match = g(reread, "manifest_match").as_bool().unwrap_or(false);
    ledger.slot(
        "field",
        g(reread, "claimed_manifest_sha256"),
        g(reread, "recomputed_manifest_sha256"),
        Some("reread.recomputed_manifest_sha256"),
        None,
        None,
        Some(!manifest_match),
    );
}

fn compare_digest(ledger: &mut Ledger, claimed: &JsonValue, recomputed: &JsonValue) {
    let own_digest = JsonValue::str(contract::receipt_digest(claimed));
    ledger.slot(
        "field",
        g(claimed, "receipt_digest"),
        &own_digest,
        Some("receipt_digest"),
        None,
        None,
        None,
    );
    ledger.slot(
        "field",
        g(claimed, "receipt_digest"),
        g(recomputed, "receipt_digest"),
        Some("receipt_digest"),
        None,
        None,
        None,
    );
}

fn diagnostic(
    delivery_id: &str,
    party_id: &str,
    state: &str,
    message: &str,
    exit_code: i64,
) -> JsonValue {
    JsonValue::obj(vec![
        ("schema", JsonValue::str(contract::VERIFY_SCHEMA)),
        ("delivery_id", JsonValue::str(delivery_id)),
        (DIAGNOSTIC_KEY, JsonValue::Bool(true)),
        (
            "verifier",
            JsonValue::obj(vec![
                ("party_id", JsonValue::str(party_id)),
                (
                    "tool",
                    JsonValue::str(format!("byteproof {}", PRODUCT_VERSION)),
                ),
            ]),
        ),
        (
            "comparison",
            JsonValue::obj(vec![
                ("status", JsonValue::str(state)),
                ("first_divergence", JsonValue::Null),
                ("mismatch_count", JsonValue::Int(0)),
            ]),
        ),
        ("exit_code", JsonValue::Int(exit_code)),
        ("staged_reason", JsonValue::str(message)),
    ])
}

pub fn verify_artifact(
    artifact: &str,
    manifest_path: &str,
    profile_path: &str,
    receipt_path: &str,
    out_dir: &str,
    party_id: &str,
) -> Result<VerifyOutcome, OrganError> {
    let party_len = party_id.chars().count();
    if !(1..=80).contains(&party_len) {
        return Err(input(format!(
            "--party-id 必须是 1–80 字符的非空字符串：{}",
            py_repr_str(party_id)
        )));
    }
    store::check_output_dir(out_dir)?;
    let profile = store::read_json_object(profile_path, "profile")?;
    let subject_value = g(&profile, "delivery_id");
    let subject: Option<String> = if is_valid_delivery_id(subject_value) {
        subject_value.as_str().map(|s| s.to_string())
    } else {
        None
    };
    match verify_inner(
        artifact,
        manifest_path,
        &profile,
        profile_path,
        receipt_path,
        out_dir,
        party_id,
    ) {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            let state = if err.code == 2 && err.name == "InputInvalid" {
                Some(("invalid_input", 2i64))
            } else if err.code == 3 && err.name == "ContractBreach" {
                Some(("contract_breach", 3i64))
            } else {
                None
            };
            if let (Some((state, code)), Some(delivery)) = (state, &subject) {
                let payload = diagnostic(delivery, party_id, state, &err.message, code);
                store::stage_only(out_dir, delivery, "verify", &payload);
            }
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_inner(
    artifact: &str,
    manifest_path: &str,
    profile: &JsonValue,
    profile_path: &str,
    receipt_path: &str,
    out_dir: &str,
    party_id: &str,
) -> Result<VerifyOutcome, OrganError> {
    contract::validate_profile(profile)?;
    let manifest = store::read_json_object(manifest_path, "manifest")?;
    contract::validate_manifest(&manifest)?;
    let receipt = store::read_json_object(receipt_path, "receipt")?;
    contract::validate_receipt(&receipt, false)?;

    let delivery_id = g(profile, "delivery_id").as_str().unwrap_or("").to_string();
    for (label, value) in [
        ("manifest", g(&manifest, "delivery_id")),
        ("receipt", g(&receipt, "delivery_id")),
    ] {
        let text = value.as_str().unwrap_or("");
        if text != delivery_id {
            return Err(breach(format!(
                "{}.delivery_id 与 profile.delivery_id 不一致：{} != {}（三个输入必须是同一批交付）",
                label, text, delivery_id
            )));
        }
    }

    let profile_sha256 = reader::file_sha256(profile_path)?;
    let manifest_sha256 = reader::file_sha256(manifest_path)?;
    let receipt_sha256 = reader::file_sha256(receipt_path)?;

    let manifest_limits = Limits::from_json(g(g(&manifest, "coverage"), "limits"));
    let reading = reader::read_entries(artifact, Some(&manifest_limits))?;
    let derived = g(&manifest, "derived_from");
    let recomputed_manifest = reader::build_manifest(
        &reading,
        &delivery_id,
        g(derived, "source").as_str(),
        g(derived, "build_command").as_str(),
    );
    contract::validate_manifest(&recomputed_manifest)?;
    let claimed_digest = contract::sha256_of_text(&serialize(&manifest));
    let rebuilt_digest = contract::sha256_of_text(&serialize(&recomputed_manifest));
    let reread = JsonValue::obj(vec![
        (
            "artifact_sha256_before",
            JsonValue::str(reading.sha256.clone()),
        ),
        (
            "artifact_sha256_after",
            JsonValue::str(reading.sha256_after.clone()),
        ),
        ("artifact_unchanged", JsonValue::Bool(true)),
        (
            "entries_total",
            JsonValue::Int(reading.entries_total as i64),
        ),
        ("entries_read", JsonValue::Int(reading.entries.len() as i64)),
        (
            "claimed_manifest_sha256",
            JsonValue::str(claimed_digest.clone()),
        ),
        (
            "recomputed_manifest_sha256",
            JsonValue::str(rebuilt_digest.clone()),
        ),
        (
            "manifest_match",
            JsonValue::Bool(claimed_digest == rebuilt_digest),
        ),
    ]);

    let profile_limits = Limits::from_json(g(profile, "budget"));
    let second_reading = reader::read_entries(artifact, Some(&profile_limits))?;
    let (recomputed, _digest) = accept_core(
        artifact,
        &recomputed_manifest,
        &manifest_sha256,
        profile,
        &profile_sha256,
        None,
        "sender",
        Some(&second_reading),
    )?;

    let mut ledger = Ledger::new();
    compare_artifact(&mut ledger, &receipt, &recomputed);
    compare_entries(&mut ledger, &receipt, &recomputed);
    compare_auditors(&mut ledger, &receipt, &recomputed);
    compare_findings(&mut ledger, &receipt, &recomputed);
    compare_result(&mut ledger, &receipt, &recomputed);
    compare_inputs(&mut ledger, &receipt, &reread, &profile_sha256);
    compare_digest(&mut ledger, &receipt, &recomputed);

    let recomputed_status = g(&recomputed, "status").as_str().unwrap_or("").to_string();
    let status = if recomputed_status == "incomplete" {
        "incomplete"
    } else if ledger.count() > 0 {
        "mismatch"
    } else {
        "match"
    };
    let first = ledger.first();
    let summary = g(g(&recomputed, "coverage"), "summary");
    let result = g(&recomputed, "result");
    let receipt_identity = g(&receipt, "identity");
    let exit_code = contract::comparison_exit(status).unwrap_or(1);
    let verify = JsonValue::obj(vec![
        ("schema", JsonValue::str(contract::VERIFY_SCHEMA)),
        ("delivery_id", JsonValue::str(delivery_id.clone())),
        (
            "verifier",
            JsonValue::obj(vec![
                ("party_id", JsonValue::str(party_id)),
                (
                    "tool",
                    JsonValue::str(format!("byteproof {}", PRODUCT_VERSION)),
                ),
            ]),
        ),
        (
            "artifact",
            JsonValue::obj(vec![
                ("filename", JsonValue::str(reading.filename.clone())),
                ("format", JsonValue::str(reading.format.clone())),
                ("size_bytes", JsonValue::Int(reading.size_bytes as i64)),
                ("sha256", JsonValue::str(reading.sha256.clone())),
            ]),
        ),
        (
            "profile_ref",
            JsonValue::obj(vec![
                ("delivery_id", JsonValue::str(delivery_id.clone())),
                ("sha256", JsonValue::str(profile_sha256.clone())),
            ]),
        ),
        (
            "receipt_ref",
            JsonValue::obj(vec![
                (
                    "delivery_id",
                    JsonValue::str(g(&receipt, "delivery_id").as_str().unwrap_or("")),
                ),
                ("sha256", JsonValue::str(receipt_sha256.clone())),
                (
                    "status",
                    JsonValue::str(g(&receipt, "status").as_str().unwrap_or("")),
                ),
                (
                    "receipt_digest",
                    JsonValue::str(g(&receipt, "receipt_digest").as_str().unwrap_or("")),
                ),
                (
                    "artifact_sha256",
                    JsonValue::str(
                        g(g(receipt_identity, "artifact"), "sha256")
                            .as_str()
                            .unwrap_or(""),
                    ),
                ),
                (
                    "manifest_sha256",
                    JsonValue::str(
                        g(g(receipt_identity, "manifest"), "sha256")
                            .as_str()
                            .unwrap_or(""),
                    ),
                ),
            ]),
        ),
        ("reread", reread.clone()),
        (
            "recompute",
            JsonValue::obj(vec![
                ("performed", JsonValue::Bool(true)),
                ("trusted_receipt_numbers", JsonValue::Bool(false)),
                ("trusted_receipt_results", JsonValue::Bool(false)),
                ("source", JsonValue::str(contract::RECOMPUTE_SOURCE)),
                ("status", JsonValue::str(recomputed_status.clone())),
                (
                    "coverage_summary",
                    JsonValue::obj(vec![
                        (
                            "required_entry_total",
                            g(summary, "required_entry_total").clone(),
                        ),
                        (
                            "required_entry_checked",
                            g(summary, "required_entry_checked").clone(),
                        ),
                        (
                            "required_auditor_total",
                            g(summary, "required_auditor_total").clone(),
                        ),
                        (
                            "required_auditor_checked",
                            g(summary, "required_auditor_checked").clone(),
                        ),
                        ("status", g(summary, "status").clone()),
                    ]),
                ),
                (
                    "finding_counts",
                    JsonValue::obj(vec![
                        ("error", g(result, "error_count").clone()),
                        ("warn", g(result, "warn_count").clone()),
                        ("info", g(result, "info_count").clone()),
                        ("blocking", g(result, "blocking_count").clone()),
                    ]),
                ),
                ("first_divergence", first.clone()),
            ]),
        ),
        (
            "integrity",
            JsonValue::obj(vec![
                ("scope", JsonValue::str(contract::INTEGRITY_SCOPE)),
                (
                    "artifact_sha256_recheck",
                    JsonValue::Bool(py_eq(
                        &JsonValue::str(reading.sha256.clone()),
                        g(g(receipt_identity, "artifact"), "sha256"),
                    )),
                ),
                (
                    "profile_sha256_recheck",
                    JsonValue::Bool(py_eq(
                        &JsonValue::str(profile_sha256.clone()),
                        g(g(receipt_identity, "profile"), "sha256"),
                    )),
                ),
                (
                    "manifest_sha256_recheck",
                    JsonValue::Bool(py_eq(
                        &JsonValue::str(claimed_digest.clone()),
                        g(g(receipt_identity, "manifest"), "sha256"),
                    )),
                ),
            ]),
        ),
        (
            "comparison",
            JsonValue::obj(vec![
                ("status", JsonValue::str(status)),
                ("first_divergence", first.clone()),
                ("mismatch_count", JsonValue::Int(ledger.count() as i64)),
            ]),
        ),
        ("exit_code", JsonValue::Int(exit_code as i64)),
    ]);
    contract::validate_verify(&verify)?;
    let final_name = store::stage_and_publish(
        out_dir,
        &delivery_id,
        "verify",
        &verify,
        Some(contract::validate_verify),
    )?;
    Ok(VerifyOutcome {
        verify,
        exit_code,
        final_name,
    })
}
