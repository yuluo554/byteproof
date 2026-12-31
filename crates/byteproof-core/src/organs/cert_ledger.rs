//! Organ `cert-ledger`: 证书/私钥台账 -> 缺陷账本。
//!
//! 1:1 port of `src/byteproof/auditors/cert_ledger/{audit,hygiene,ledger,diff,timebase,spec}.py`.
//! 四种 mode：inventory / hygiene / report / containers。

mod diff;
mod hygiene;
mod ledger;
mod spec;
mod timebase;

use crate::records::{ev, rec, ERROR, INFO, WARN};
use hygiene::Finding;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;
use std::collections::BTreeMap;
use timebase::{parse_as_of, AsOf};

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_value = subject.get("mode").cloned().unwrap_or(JsonValue::Null);
    let mode = match &mode_value {
        JsonValue::Str(s) if spec::MODES.contains(&s.as_str()) => s.clone(),
        other => {
            return Err(OrganError::value_error(format!(
                "subject.mode 非法：{}（允许 {}）",
                other.py_repr(),
                spec::MODES.join(" / ")
            )))
        }
    };
    match mode.as_str() {
        "inventory" => inventory(subject, basis),
        "hygiene" => hygiene_mode(subject, basis),
        "report" => report_mode(subject, basis),
        _ => containers_mode(subject, basis),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    verdict: &str,
    message: &str,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    records.push(rec(basis, rule_id, verdict, message, path, evidence)?);
    Ok(())
}

fn object_pairs(value: &JsonValue) -> Vec<(String, JsonValue)> {
    value
        .as_object()
        .map(|pairs| pairs.to_vec())
        .unwrap_or_default()
}

fn finding_verdict(severity: &str) -> &'static str {
    if severity == "INFO" {
        INFO
    } else {
        WARN
    }
}

fn finding_records(
    records: &mut Vec<Record>,
    basis: &Basis,
    findings: &[Finding],
) -> Result<(), OrganError> {
    for (index, finding) in findings.iter().enumerate() {
        let subject_tail = if finding.subject.is_empty() {
            String::new()
        } else {
            format!("：{}", finding.subject)
        };
        let message = format!(
            "{}（severity={}）{}",
            finding.code, finding.severity, subject_tail
        );
        let path = format!("findings[{}]", index);
        emit(
            records,
            basis,
            &finding.rule_id,
            finding_verdict(&finding.severity),
            &message,
            &path,
            ev(vec![
                ("code", JsonValue::str(finding.code.clone())),
                ("severity", JsonValue::str(finding.severity.clone())),
                ("subject", JsonValue::str(finding.subject.clone())),
                ("fingerprint", JsonValue::str(finding.fingerprint.clone())),
                ("block", JsonValue::str(finding.block.clone())),
                ("evidence", finding.evidence.clone()),
            ]),
        )?;
    }
    Ok(())
}

fn suppressed_record(
    records: &mut Vec<Record>,
    basis: &Basis,
    suppressed: &BTreeMap<String, i64>,
) -> Result<(), OrganError> {
    if suppressed.is_empty() {
        return Ok(());
    }
    let total: i64 = suppressed.values().sum();
    let by_code = JsonValue::Object(
        suppressed
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
            .collect(),
    );
    let message = format!(
        "策略把 {} 类规则设为 off；被抑制的结论仍计数（静默不等于干净）",
        suppressed.len()
    );
    emit(
        records,
        basis,
        spec::RULE_POLICY_SUPPRESSED,
        INFO,
        &message,
        "policy",
        ev(vec![
            ("suppressed_by_code", by_code),
            ("suppressed", JsonValue::Int(total)),
        ]),
    )?;
    Ok(())
}

fn summary_record(
    records: &mut Vec<Record>,
    basis: &Basis,
    summary: &JsonValue,
    containers: i64,
) -> Result<(), OrganError> {
    let records_obj = summary.get("records").cloned().unwrap_or(JsonValue::Null);
    let n = |key: &str| -> i64 { records_obj.get(key).and_then(|v| v.as_i64()).unwrap_or(0) };
    let message = format!(
        "台账摘要：{} 证书 / {} 私钥 / {} 容器 / {} 诊断",
        n("certs"),
        n("keys"),
        containers,
        n("diagnostics")
    );
    emit(
        records,
        basis,
        spec::RULE_LEDGER_SUMMARY,
        INFO,
        &message,
        "ledger",
        ev(vec![
            ("summary", summary.clone()),
            ("containers", JsonValue::Int(containers)),
        ]),
    )?;
    Ok(())
}

fn mode_text(subject: &JsonValue) -> String {
    match subject.get("mode") {
        Some(v) => py_str(v),
        None => "None".to_string(),
    }
}

fn require_as_of(subject: &JsonValue) -> Result<AsOf, OrganError> {
    let present = subject
        .as_object()
        .map(|pairs| pairs.iter().any(|(k, _)| k == "as_of"))
        .unwrap_or(false);
    if !present {
        return Err(OrganError::value_error(format!(
            "mode={} 需要 subject.as_of（没有「当前时间」缺省值）",
            mode_text(subject)
        )));
    }
    parse_as_of(subject.get("as_of"))
}

fn policy_of(subject: &JsonValue) -> Result<JsonValue, OrganError> {
    hygiene::resolve_policy(subject.get("policy"))
}

fn require_ledger(subject: &JsonValue) -> Result<JsonValue, OrganError> {
    let value = match subject.get("ledger") {
        Some(v) if !v.is_null() => v.clone(),
        _ => {
            return Err(OrganError::value_error(format!(
                "mode={} 需要 subject.ledger（台账对象）",
                mode_text(subject)
            )))
        }
    };
    ledger::validate_ledger(&value)
}

fn inventory(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let entries = match subject.get("entries") {
        Some(v) if !v.is_null() => v,
        _ => {
            return Err(OrganError::value_error(
                "mode=inventory 需要 subject.entries（已解码条目事实数组）",
            ))
        }
    };
    let built = ledger::build_ledger(entries)?;
    let summary = built.get("summary").cloned().unwrap_or(JsonValue::Null);
    let n = |key: &str| -> i64 { summary.get(key).and_then(|v| v.as_i64()).unwrap_or(0) };
    let message = format!(
        "台账：{} 证书 / {} 私钥 / {} 容器 / {} 诊断",
        n("certs"),
        n("keys"),
        n("containers"),
        n("diagnostics")
    );
    let mut records: Vec<Record> = Vec::new();
    emit(
        &mut records,
        basis,
        spec::RULE_INVENTORY,
        INFO,
        &message,
        "ledger",
        object_pairs(&built),
    )?;
    Ok(records)
}

fn ledger_containers_count(ledger: &JsonValue) -> i64 {
    match ledger.get("containers") {
        Some(JsonValue::Array(items)) => items.len() as i64,
        _ => 0,
    }
}

fn hygiene_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let ledger = require_ledger(subject)?;
    let as_of = require_as_of(subject)?;
    let policy = policy_of(subject)?;
    let result = hygiene::evaluate_findings(&ledger, &policy, &as_of)?;
    let mut records: Vec<Record> = Vec::new();
    summary_record(
        &mut records,
        basis,
        &result.summary,
        ledger_containers_count(&ledger),
    )?;
    finding_records(&mut records, basis, &result.findings)?;
    suppressed_record(&mut records, basis, &result.suppressed)?;
    Ok(records)
}

fn report_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let ledger = require_ledger(subject)?;
    let as_of = require_as_of(subject)?;
    let policy = policy_of(subject)?;
    let result = hygiene::evaluate_findings(&ledger, &policy, &as_of)?;
    let mut records: Vec<Record> = Vec::new();
    summary_record(
        &mut records,
        basis,
        &result.summary,
        ledger_containers_count(&ledger),
    )?;
    finding_records(&mut records, basis, &result.findings)?;
    suppressed_record(&mut records, basis, &result.suppressed)?;

    let rows = hygiene::expiry_rows(&result.findings);
    let shown: Vec<JsonValue> = match subject.get("top") {
        None | Some(JsonValue::Null) => rows.clone(),
        Some(JsonValue::Int(n)) if *n >= 0 => rows.iter().take(*n as usize).cloned().collect(),
        Some(JsonValue::BigInt(_)) => rows.clone(),
        _ => return Err(OrganError::value_error("subject.top 必须是 >= 0 的整数")),
    };
    let message = format!(
        "到期表：{} 条（展示 {} 条，按 not_after 升序）",
        rows.len(),
        shown.len()
    );
    emit(
        &mut records,
        basis,
        spec::RULE_EXPIRY_TABLE,
        INFO,
        &message,
        "expiries",
        ev(vec![
            ("expiries_total", JsonValue::Int(rows.len() as i64)),
            ("expiries_shown", JsonValue::Int(shown.len() as i64)),
            ("rows", JsonValue::Array(shown)),
        ]),
    )?;

    if let Some(baseline) = subject.get("baseline") {
        if !baseline.is_null() {
            let before = diff::certificate_rows(&ledger);
            let difference = diff::diff_against(baseline, &before)?;
            let count = |key: &str| -> i64 {
                difference
                    .get(key)
                    .and_then(|v| v.as_array())
                    .map(|a| a.len() as i64)
                    .unwrap_or(0)
            };
            let message = format!(
                "基线差异：新增 {} / 移除 {} / 轮换 {}",
                count("added"),
                count("removed"),
                count("rotated")
            );
            emit(
                &mut records,
                basis,
                spec::RULE_DIFF,
                INFO,
                &message,
                "diff",
                object_pairs(&difference),
            )?;
        }
    }

    let threshold_value = match subject.get("fail_on") {
        Some(v) if v.truthy() => v.clone(),
        _ => JsonValue::str(py_str(hygiene::require_dotted(
            &policy,
            "report.default_fail_on",
        )?)),
    };
    let threshold = match &threshold_value {
        JsonValue::Str(s) if spec::FAIL_ON_VALUES.contains(&s.as_str()) => s.clone(),
        other => {
            return Err(OrganError::value_error(format!(
                "subject.fail_on 非法：{}（允许 {}）",
                other.py_repr(),
                spec::FAIL_ON_VALUES.join(" / ")
            )))
        }
    };
    if hygiene::threshold_reached(&result.findings, &threshold) {
        let limit = spec::severity_rank(&threshold);
        let crossed: Vec<&Finding> = result
            .findings
            .iter()
            .filter(|f| spec::severity_rank(&f.severity) <= limit)
            .collect();
        let mut codes: Vec<String> = crossed.iter().map(|f| f.code.clone()).collect();
        codes.sort();
        codes.dedup();
        let message = format!(
            "达到报告阈值 {}：{} 条 finding 触发阻断（exit 1）",
            threshold,
            crossed.len()
        );
        emit(
            &mut records,
            basis,
            spec::RULE_THRESHOLD_REACHED,
            ERROR,
            &message,
            "gate",
            ev(vec![
                ("fail_on", threshold_value),
                ("crossed", JsonValue::Int(crossed.len() as i64)),
                (
                    "codes",
                    JsonValue::Array(codes.into_iter().map(JsonValue::str).collect()),
                ),
            ]),
        )?;
    }
    Ok(records)
}

fn containers_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let containers = subject
        .get("containers")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let containers_ok = match &containers {
        JsonValue::Array(items) => items.iter().all(|item| item.as_object().is_some()),
        _ => false,
    };
    if !containers_ok {
        return Err(OrganError::value_error(
            "mode=containers 需要 subject.containers（对象数组）",
        ));
    }
    let diagnostics = subject
        .get("diagnostics")
        .cloned()
        .unwrap_or(JsonValue::Array(Vec::new()));
    let diagnostics_ok = match &diagnostics {
        JsonValue::Array(items) => items.iter().all(|item| item.as_object().is_some()),
        _ => false,
    };
    if !diagnostics_ok {
        return Err(OrganError::value_error(
            "subject.diagnostics 必须是对象数组",
        ));
    }
    let policy = policy_of(subject)?;
    let synthetic = JsonValue::obj(vec![
        ("containers", containers.clone()),
        ("diagnostics", diagnostics.clone()),
    ]);
    let as_of = AsOf {
        raw: String::new(),
        seconds: 0,
    };
    let result = hygiene::evaluate_findings(&synthetic, &policy, &as_of)?;
    let mut records: Vec<Record> = Vec::new();
    let diag_count = match &diagnostics {
        JsonValue::Array(items) => items.len() as i64,
        _ => 0,
    };
    let summary = JsonValue::obj(vec![
        (
            "records",
            JsonValue::obj(vec![
                ("certs", JsonValue::Int(0)),
                ("keys", JsonValue::Int(0)),
                ("diagnostics", JsonValue::Int(diag_count)),
            ]),
        ),
        (
            "findings",
            result
                .summary
                .get("findings")
                .cloned()
                .unwrap_or(JsonValue::Null),
        ),
        (
            "by_severity",
            result
                .summary
                .get("by_severity")
                .cloned()
                .unwrap_or(JsonValue::Null),
        ),
        (
            "suppressed",
            result
                .summary
                .get("suppressed")
                .cloned()
                .unwrap_or(JsonValue::Null),
        ),
    ]);
    let container_count = match &containers {
        JsonValue::Array(items) => items.len() as i64,
        _ => 0,
    };
    summary_record(&mut records, basis, &summary, container_count)?;
    finding_records(&mut records, basis, &result.findings)?;
    suppressed_record(&mut records, basis, &result.suppressed)?;
    Ok(records)
}
