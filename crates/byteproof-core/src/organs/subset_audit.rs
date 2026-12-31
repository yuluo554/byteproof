//! Organ `subset-audit`: 字体子集产物体检账本。
//!
//! 1:1 port of `src/byteproof/auditors/subset_audit/{spec,api,core}.py`.
//! 三模式 = coverage-diff / layout-survival / metadata；Finding 排序口径
//! （module → severity 序 → primary_key）与账本 verdict 折算原样保留。

mod common;
mod coverage;
mod layout;
mod metadata;
mod unicode_tables;

use crate::records::{ev, rec, ERROR, INFO, WARN};
use common::*;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_value = subject
        .get("mode")
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEFAULT_MODE.to_string()));
    let mode = match &mode_value {
        JsonValue::Str(s) if MODES.contains(&s.as_str()) => s.clone(),
        other => {
            return Err(OrganError::value_error(format!(
                "mode 必须是 {} 之一，实际 {}",
                MODES.join("/"),
                other.py_repr()
            )))
        }
    };
    let outcome = match mode.as_str() {
        "coverage-diff" => coverage_mode(subject)?,
        "layout-survival" => layout_mode(subject)?,
        _ => metadata::metadata_mode(subject)?,
    };
    let mut records = build_records(&outcome, basis)?;
    let summary = summary_record(&mode, &outcome, &records, basis)?;
    records.push(summary);
    Ok(records)
}

// ---------------------------------------------------------------- 模式分发
fn coverage_mode(subject: &JsonValue) -> Result<Outcome, OrganError> {
    let required_text = match subject.get("required_text") {
        Some(v) if v.truthy() => match v {
            JsonValue::Str(s) => s.clone(),
            other => py_str(other),
        },
        _ => String::new(),
    };
    let mut required0: Vec<i64> = Vec::new();
    for ch in required_text.chars() {
        let cp = ch as i64;
        if matches!(cp, 0x0A | 0x0D | 0x09) {
            continue;
        }
        if !required0.contains(&cp) {
            required0.push(cp);
        }
    }
    for item in set_items(subject.get("required")) {
        let cp = py_int(&item)?;
        if !required0.contains(&cp) {
            required0.push(cp);
        }
    }
    let source_cmap = match subject.get("source_cmap") {
        Some(v) if v.truthy() => v.clone(),
        _ => JsonValue::Object(Vec::new()),
    };
    let subset_cmap: Option<JsonValue> =
        subject.get("subset_cmap").filter(|v| !v.is_null()).cloned();
    let strict_source = match subject.get("options") {
        Some(v) if v.truthy() => v.get("strict_source").map(|x| x.truthy()).unwrap_or(false),
        _ => false,
    };
    let source_facts = subject
        .get("source_cmap_facts")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let subset_facts = subject
        .get("subset_cmap_facts")
        .cloned()
        .unwrap_or(JsonValue::Null);
    coverage::evaluate_coverage(
        &required0,
        &source_cmap,
        subset_cmap.as_ref(),
        strict_source,
        &source_facts,
        &subset_facts,
    )
}

fn layout_mode(subject: &JsonValue) -> Result<Outcome, OrganError> {
    let empty_flat = || JsonValue::obj(vec![("GSUB", JsonValue::Null), ("GPOS", JsonValue::Null)]);
    let source_flat = match subject.get("source_layout") {
        Some(v) if v.truthy() => v.clone(),
        _ => empty_flat(),
    };
    let subset_flat = match subject.get("subset_layout") {
        Some(v) if v.truthy() => v.clone(),
        _ => empty_flat(),
    };
    layout::compare_layout(&source_flat, &subset_flat)
}

// ---------------------------------------------------------------- 记录构造
fn merge_evidence(target: &mut Vec<(String, JsonValue)>, extra: &[(String, JsonValue)]) {
    for (k, v) in extra {
        if let Some(slot) = target.iter_mut().find(|(key, _)| key == k) {
            slot.1 = v.clone();
        } else {
            target.push((k.clone(), v.clone()));
        }
    }
}

fn rule_of(f: &Finding) -> (String, &'static str) {
    let mapped: Option<(&str, &'static str)> = match (f.module, f.code.as_str()) {
        ("coverage-diff", "MISSING_IN_SOURCE") => Some(("sa-missing-in-source", WARN)),
        ("coverage-diff", "LOST_IN_SUBSET") => Some(("sa-lost-in-subset", ERROR)),
        ("layout-survival", "LAYOUT_FEATURE_LOST") => Some(("sa-layout-feature-lost", ERROR)),
        ("layout-survival", "LAYOUT_LIGATURE_LOST") => Some(("sa-layout-ligature-lost", ERROR)),
        ("layout-survival", "LAYOUT_LIGATURE_RENAMED") => {
            Some(("sa-layout-ligature-renamed", WARN))
        }
        _ => None,
    };
    if let Some((rule, verdict)) = mapped {
        return (rule.to_string(), verdict);
    }
    if f.severity == "error" {
        return ("sa-generic-error".to_string(), ERROR);
    }
    if f.severity == "warn" {
        return ("sa-generic-warn".to_string(), WARN);
    }
    ("sa-generic-note".to_string(), INFO)
}

fn meta_rule(code: &str) -> Option<(&'static str, &'static str)> {
    match code {
        "CODEPAGE_CLAIMS_LATIN1_WITHOUT_COVERAGE" => {
            Some(("sa-codepage-latin1-overdeclared", ERROR))
        }
        "UNICODE_RANGE_OVER_DECLARED" => Some(("sa-unicode-range-overdeclared", WARN)),
        "MAXP_NUM_GLYPHS_MISMATCH" => Some(("sa-maxp-mismatch", ERROR)),
        "CHAR_INDEX_MISMATCH" => Some(("sa-char-index-mismatch", WARN)),
        _ => None,
    }
}

fn skip_rule(module: &str, reason: &str) -> &'static str {
    match (module, reason) {
        ("coverage-diff", "no_cmap_table") => "sa-skip-no-cmap",
        ("coverage-diff", "no_unicode_cmap") => "sa-skip-no-unicode-cmap",
        ("layout-survival", "no_layout_tables") => "sa-skip-no-layout-tables",
        ("layout-survival", "layout_tables_missing_on_one_side") => "sa-skip-layout-one-side",
        ("metadata", "no_os2_table") => "sa-skip-no-os2",
        ("metadata", "no_name_table") => "sa-skip-no-name",
        ("metadata", "no_cmap_table") => "sa-skip-no-cmap",
        ("metadata", "no_unicode_cmap") => "sa-skip-no-unicode-cmap",
        ("metadata", "no_outline_table") => "sa-skip-no-outline",
        _ => "sa-skip-other",
    }
}

fn build_records(outcome: &Outcome, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let strict_source = outcome
        .summary
        .get("strict_source")
        .map(|v| v.truthy())
        .unwrap_or(false);
    let mut findings = outcome.findings.clone();
    sort_findings(&mut findings);
    let mut records: Vec<Record> = Vec::new();
    for f in &findings {
        let (mut rule, mut verdict) = rule_of(f);
        if NAME_CODES.iter().any(|(_, code, _)| *code == f.code) {
            rule = "sa-name-stripped".to_string();
            verdict = WARN;
        }
        if let Some((rid, v)) = meta_rule(&f.code) {
            rule = rid.to_string();
            verdict = v;
        }
        if f.code == CODE_MISSING {
            verdict = if strict_source { ERROR } else { WARN };
        }
        let mut evidence: Vec<(String, JsonValue)> = vec![
            ("module".to_string(), JsonValue::str(f.module)),
            ("code".to_string(), JsonValue::str(f.code.clone())),
            ("severity".to_string(), JsonValue::str(f.severity)),
            ("spec_ref".to_string(), JsonValue::str(f.spec_ref.clone())),
        ];
        merge_evidence(&mut evidence, &f.evidence);
        let path = format!("{}:{}", f.module, f.primary_key);
        records.push(rec(basis, &rule, verdict, &f.message, &path, evidence)?);
    }
    for s in &outcome.skips {
        let rule = skip_rule(s.module, &s.reason);
        let message = format!("SKIPPED({}): {}", s.reason, s.detail);
        let path = format!("{}:{}", s.module, s.reason);
        let evidence = ev(vec![
            ("module", JsonValue::str(s.module)),
            ("skipped", JsonValue::Bool(true)),
            ("reason", JsonValue::str(s.reason.clone())),
            ("detail", JsonValue::str(s.detail.clone())),
        ]);
        records.push(rec(basis, rule, INFO, &message, &path, evidence)?);
    }
    Ok(records)
}

fn summary_record(
    mode: &str,
    outcome: &Outcome,
    records: &[Record],
    basis: &Basis,
) -> Result<Record, OrganError> {
    let errors = records.iter().filter(|r| r.verdict == ERROR).count();
    let warns = records.iter().filter(|r| r.verdict == WARN).count();
    let infos = records.iter().filter(|r| r.verdict == INFO).count();
    let message = format!(
        "mode={}：error={} warn={} info={}",
        mode, errors, warns, infos
    );
    let summary_value = if outcome.summary.truthy() {
        outcome.summary.clone()
    } else {
        JsonValue::Object(Vec::new())
    };
    let evidence = ev(vec![
        ("mode", JsonValue::str(mode)),
        ("error", JsonValue::Int(errors as i64)),
        ("warn", JsonValue::Int(warns as i64)),
        ("info", JsonValue::Int(infos as i64)),
        ("summary", summary_value),
    ]);
    rec(basis, "sa-summary", INFO, &message, "summary", evidence)
}
