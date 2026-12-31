//! Organ \`config-drift\`: configuration differences -> defect ledger.
//!
//! 1:1 port of \`src/byteproof/auditors/config_drift/{spec,classify,value,audit}.py\`:
//! value-family canonicalisation (exact rationals) -> six-class impact
//! classification -> semver subclass -> gate semantics (fail-on /
//! allow-indeterminate / indeterminate blocks by default).

mod classify;
pub(crate) mod value;

use crate::records::{rec, ERROR, INFO, WARN};
use classify::{Classified, Entry};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::ledger::Record;
use value::Canonical;

const RULE_RESOURCE: &str = "cfg-resource-shrink";
const RULE_DEPLOY: &str = "cfg-deploy-shrink";
const RULE_IMAGE: &str = "cfg-image-change";
const RULE_EXPOSURE: &str = "cfg-exposure";
const RULE_CONFIG: &str = "cfg-config-change";
const RULE_COSMETIC: &str = "cfg-cosmetic";
const RULE_INDETERMINATE: &str = "cfg-indeterminate";
const RULE_GATE: &str = "cfg-gate";
const RULE_SUMMARY: &str = "cfg-summary";

fn rule_by_class(class: &str) -> &'static str {
    match class {
        classify::RESOURCE_SHRINK => RULE_RESOURCE,
        classify::DEPLOY_SHRINK => RULE_DEPLOY,
        classify::IMAGE_CHANGE => RULE_IMAGE,
        classify::EXPOSURE => RULE_EXPOSURE,
        classify::CONFIG_CHANGE => RULE_CONFIG,
        _ => RULE_COSMETIC,
    }
}

fn verdict_for(rule_id: &str) -> &'static str {
    match rule_id {
        RULE_RESOURCE | RULE_DEPLOY | RULE_IMAGE | RULE_EXPOSURE | RULE_CONFIG
        | RULE_INDETERMINATE => WARN,
        RULE_COSMETIC | RULE_SUMMARY => INFO,
        _ => ERROR,
    }
}

struct Settings {
    fail_on: Vec<String>,
    allow_indeterminate: bool,
}

fn resolve_params(params: Option<&JsonValue>) -> Result<Settings, OrganError> {
    let mut fail_on: Vec<String> = Vec::new();
    let mut allow = false;
    match params {
        Some(v) if !v.is_null() => {
            let obj = match v.as_object() {
                Some(o) => o,
                None => return Err(OrganError::value_error("params 必须是 JSON 对象")),
            };
            if !obj.is_empty() {
                let mut unknown: Vec<&str> = obj
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .filter(|k| *k != "fail_on" && *k != "allow_indeterminate")
                    .collect();
                unknown.sort_unstable();
                unknown.dedup();
                if !unknown.is_empty() {
                    return Err(OrganError::value_error(format!(
                        "未知的 params 键：{}",
                        unknown.join(", ")
                    )));
                }
                if let Some(value) = v.get("fail_on") {
                    let items = match value.as_array() {
                        Some(a) => a,
                        None => return Err(OrganError::value_error("params.fail_on 必须是列表")),
                    };
                    for item in items {
                        let known = item
                            .as_str()
                            .map(|s| classify::ALL_CLASSES.contains(&s))
                            .unwrap_or(false);
                        if !known {
                            return Err(OrganError::value_error(format!(
                                "params.fail_on 含未知类：{}",
                                item.py_repr()
                            )));
                        }
                    }
                    fail_on = items
                        .iter()
                        .map(|item| item.as_str().unwrap_or("").to_string())
                        .collect();
                    fail_on.sort();
                    fail_on.dedup();
                }
                if let Some(value) = v.get("allow_indeterminate") {
                    match value.as_bool() {
                        Some(b) => allow = b,
                        None => {
                            return Err(OrganError::value_error(
                                "params.allow_indeterminate 必须是布尔值",
                            ))
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(Settings {
        fail_on,
        allow_indeterminate: allow,
    })
}

fn canonical_evidence(canonical: &Option<Canonical>) -> JsonValue {
    match canonical {
        None => JsonValue::Null,
        Some(c) => JsonValue::obj_owned(vec![
            ("family".to_string(), JsonValue::str(c.family)),
            ("text".to_string(), JsonValue::str(c.text.clone())),
            (
                "rat".to_string(),
                match &c.rat {
                    None => JsonValue::Null,
                    Some(f) => JsonValue::str(value::frac_to_string(f)),
                },
            ),
            (
                "ns".to_string(),
                match &c.ns {
                    None => JsonValue::Null,
                    Some(f) => JsonValue::str(value::frac_to_string(f)),
                },
            ),
            (
                "bool".to_string(),
                match c.boolean {
                    None => JsonValue::Null,
                    Some(b) => JsonValue::Bool(b),
                },
            ),
            ("state".to_string(), JsonValue::str(c.state.clone())),
        ]),
    }
}

fn fail_on_repr(fail_on: &[String]) -> String {
    if fail_on.is_empty() {
        return "未列（= 任一行为差异）".to_string();
    }
    let items: Vec<String> = fail_on.iter().map(|s| py_repr_str(s)).collect();
    format!("[{}]", items.join(", "))
}

fn add(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    message: &str,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    records.push(rec(
        basis,
        rule_id,
        verdict_for(rule_id),
        message,
        path,
        evidence,
    )?);
    Ok(())
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let settings = resolve_params(subject.get("params"))?;
    let raw_entries = match subject.get("entries").and_then(|v| v.as_array()) {
        Some(items) => items,
        None => return Err(OrganError::value_error("entries 必须是列表")),
    };
    let mut entries: Vec<Entry> = Vec::with_capacity(raw_entries.len());
    for (index, raw) in raw_entries.iter().enumerate() {
        entries.push(classify::normalize_entry(raw, index)?);
    }

    let Classified {
        entries: classified,
        summary,
    } = classify::apply(entries);
    let paths = classify::unique_paths(&classified);

    let mut records: Vec<Record> = Vec::new();
    for (path, entry) in paths.iter().zip(classified.iter()) {
        if entry.kind == classify::KIND_INDETERMINATE {
            add(
                &mut records,
                basis,
                RULE_INDETERMINATE,
                &format!("不可判定（{}）：{}", py_str(&entry.reason), entry.path),
                path,
                vec![
                    ("path".to_string(), JsonValue::str(entry.path.clone())),
                    ("reason".to_string(), entry.reason.clone()),
                ],
            )?;
            continue;
        }
        let rule = rule_by_class(entry.class);
        let evidence = vec![
            ("path".to_string(), JsonValue::str(entry.path.clone())),
            ("class".to_string(), JsonValue::str(entry.class)),
            (
                "subclass".to_string(),
                JsonValue::str(entry.subclass.clone()),
            ),
            ("class_guess".to_string(), JsonValue::Bool(entry.guess)),
            ("kind".to_string(), JsonValue::str(entry.kind)),
            ("left".to_string(), canonical_evidence(&entry.left)),
            ("right".to_string(), canonical_evidence(&entry.right)),
        ];
        let message = if entry.class == classify::COSMETIC {
            "归一后语义相同（纯书写，只计数）".to_string()
        } else if !entry.subclass.is_empty() {
            format!("{}（{}）", entry.class, entry.subclass)
        } else if entry.guess {
            format!("{}（分类不确定：class_guess=true）", entry.class)
        } else {
            entry.class.to_string()
        };
        add(&mut records, basis, rule, &message, path, evidence)?;
    }

    let (blocked, reason) =
        classify::gate(&summary, &settings.fail_on, settings.allow_indeterminate);
    if blocked {
        let message = format!(
            "门禁命中：{}（fail_on={}，allow_indeterminate={}）",
            reason,
            fail_on_repr(&settings.fail_on),
            if settings.allow_indeterminate {
                "True"
            } else {
                "False"
            }
        );
        let evidence = vec![
            ("reason".to_string(), JsonValue::str(reason.clone())),
            (
                "fail_on".to_string(),
                JsonValue::Array(
                    settings
                        .fail_on
                        .iter()
                        .map(|s| JsonValue::str(s.clone()))
                        .collect(),
                ),
            ),
            (
                "allow_indeterminate".to_string(),
                JsonValue::Bool(settings.allow_indeterminate),
            ),
            ("summary".to_string(), summary.to_json()),
        ];
        add(
            &mut records,
            basis,
            RULE_GATE,
            &message,
            "<summary>",
            evidence,
        )?;
    }

    let summary_message = format!(
        "total {} · behavioral {} · cosmetic {} · indeterminate {}",
        summary.total, summary.behavioral, summary.cosmetic, summary.indeterminate
    );
    add(
        &mut records,
        basis,
        RULE_SUMMARY,
        &summary_message,
        "<summary>",
        vec![
            ("summary".to_string(), summary.to_json()),
            ("blocked".to_string(), JsonValue::Bool(blocked)),
        ],
    )?;
    Ok(records)
}
