//! Organ `contract-drift`: cross-format contract differences -> defect ledger.
//!
//! 1:1 port of `src/byteproof/auditors/contract_drift/{spec,audit}.py`.
//! Moved over: difference facts -> R1–R7 rule hits -> three-level severity
//! (relative to policy) -> seven-grade direction judgement -> four-state
//! blast_radius (relative to deploy-order).

use crate::records::{ev, rec, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;

const POLICIES: [&str; 7] = [
    "backward",
    "backward-transitive",
    "forward",
    "forward-transitive",
    "full",
    "full-transitive",
    "none",
];
const DIRECTIONS: [&str; 4] = ["BACKWARD_OK", "FORWARD_OK", "BOTH_OK", "NONE_OK"];
const DEPLOY_ORDERS: [&str; 4] = [
    "consumers-first",
    "producers-first",
    "simultaneous",
    "replay",
];
const FORMATS: [&str; 3] = ["proto", "avro", "jsonschema"];
const NOT_GIVEN_NOTE: &str = "deploy_order_not_given";

fn is_transitive(policy: &str) -> bool {
    policy.ends_with("-transitive")
}

fn blast_radius(order: Option<&str>) -> Option<&'static str> {
    match order {
        Some("consumers-first") => Some("OLD_CONSUMER"),
        Some("producers-first") => Some("NEW_CONSUMER"),
        Some("simultaneous") => Some("BOTH"),
        Some("replay") => Some("REPLAY_ONLY"),
        _ => None,
    }
}

fn kind_rule(kind: &str) -> Option<&'static str> {
    let rule = match kind {
        "field_removed" => "R1",
        "type_changed" => "R2",
        "cardinality_changed" | "requiredness_changed" => "R3",
        "enum_narrowed" | "enum_widened" | "enum_renumbered" | "enum_changed" => "R4",
        "field_number_reused" | "reserved_conflict" | "cross_message_reuse" => "R5",
        "oneof_moved" => "R6",
        "default_changed" => "R7",
        _ => return None,
    };
    Some(rule)
}

/// (default severity, repair action)
fn rule_meta(rule_id: &str) -> (&'static str, &'static str) {
    match rule_id {
        "R1" => ("breaking", "reserve"),
        "R2" => ("breaking", "bump-and-version"),
        "R3" => ("breaking", "add-default"),
        "R4" => ("runtime-dependent", "bump-and-version"),
        "R5" => ("breaking", "reserve"),
        "R6" => ("runtime-dependent", "add-branch"),
        _ => ("non-breaking", "add-default"),
    }
}

fn severity_by_detail(rule_id: &str, detail: &JsonValue) -> Option<&'static str> {
    if rule_id != "R2" {
        return None;
    }
    match detail.as_str() {
        Some("union_widened") => Some("non-breaking"),
        Some("wire_compatible") | Some("promotion") | Some("widened") => Some("runtime-dependent"),
        _ => None,
    }
}

fn map_get(pairs: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn evidence_slot(rule_id: &str, fmt: &str) -> Option<&'static str> {
    let pairs: &[(&str, &'static str)] = match rule_id {
        "R1" => &[
            ("proto", "field_number_missing_without_reserved"),
            ("avro", "field_absent_or_renamed_without_alias"),
            ("jsonschema", "property_absent_or_removed_from_required"),
        ],
        "R2" => &[
            ("proto", "wire_incompatible_type_change"),
            ("avro", "type_or_logical_type_change"),
            ("jsonschema", "type_or_format_change"),
        ],
        "R3" => &[
            ("proto", "label_change_or_new_required_without_default"),
            ("avro", "new_field_without_default"),
            ("jsonschema", "required_list_added"),
        ],
        "R4" => &[
            ("proto", "enum_value_removed_or_renamed"),
            ("avro", "symbol_removed"),
            ("jsonschema", "enum_list_narrowed"),
        ],
        "R5" => &[("proto", "field_number_reused_or_conflicts_with_reserved")],
        "R6" => &[
            ("proto", "field_entered_or_left_oneof"),
            ("jsonschema", "oneof_or_anyof_branch_moved"),
        ],
        "R7" => &[
            ("proto", "default_value_changed"),
            ("avro", "default_changed"),
            ("jsonschema", "default_changed"),
        ],
        _ => &[],
    };
    map_get(pairs, fmt)
}

/// Explicit N/A slots per format: (rule, reason) sorted by rule.
fn not_applicable(fmt: &str) -> &'static [(&'static str, &'static str)] {
    match fmt {
        "avro" => &[
            ("R5", "Avro 无字段号概念（按字段名解析），本规则不适用"),
            ("R6", "Avro 无 oneof 概念；union 分支移动按 R2/R4 归因"),
        ],
        "jsonschema" => &[(
            "R5",
            "JSON Schema 无字段号概念（按属性名寻址），本规则不适用",
        )],
        _ => &[],
    }
}

fn rule_for_organ(rule_id: &str) -> &'static str {
    match rule_id {
        "R1" => "contract-r1",
        "R2" => "contract-r2",
        "R3" => "contract-r3",
        "R4" => "contract-r4",
        "R5" => "contract-r5",
        "R6" => "contract-r6",
        _ => "contract-r7",
    }
}

const RULE_GATE: &str = "contract-gate";
const RULE_SUMMARY: &str = "contract-summary";

/// `SEVERITY_TO_VERDICT`: breaking -> error, runtime-dependent -> warn,
/// non-breaking -> info (the engine maps severity, not `VERDICT_BY_RULE`).
fn severity_verdict(severity: &str) -> &'static str {
    match severity {
        "breaking" => ERROR,
        "runtime-dependent" => WARN,
        _ => INFO,
    }
}

fn allows(policy: &str, direction: Option<&str>) -> bool {
    if policy == "none" {
        return true;
    }
    if policy == "backward" || policy == "backward-transitive" {
        return matches!(direction, Some("BACKWARD_OK") | Some("BOTH_OK"));
    }
    if policy == "forward" || policy == "forward-transitive" {
        return matches!(direction, Some("FORWARD_OK") | Some("BOTH_OK"));
    }
    direction == Some("BOTH_OK")
}

struct Settings {
    policy: String,
    deploy_order: Option<String>,
    history: Vec<Vec<JsonValue>>,
}

fn resolve_params(params: Option<&JsonValue>) -> Result<Settings, OrganError> {
    let null = JsonValue::Null;
    let params = params.unwrap_or(&null);
    if !params.is_null() && params.as_object().is_none() {
        return Err(OrganError::value_error("params 必须是 JSON 对象"));
    }
    let mut policy = JsonValue::Str("backward".to_string());
    let mut deploy_order = JsonValue::Null;
    let mut history = JsonValue::Array(Vec::new());
    if params.truthy() {
        if let Some(obj) = params.as_object() {
            let mut unknown: Vec<&str> = obj
                .iter()
                .map(|(k, _)| k.as_str())
                .filter(|k| !matches!(*k, "policy" | "deploy_order" | "history"))
                .collect();
            unknown.sort_unstable();
            unknown.dedup();
            if !unknown.is_empty() {
                return Err(OrganError::value_error(format!(
                    "未知的 params 键：{}",
                    unknown.join(", ")
                )));
            }
        }
        if let Some(v) = params.get("policy") {
            policy = v.clone();
        }
        if let Some(v) = params.get("deploy_order") {
            deploy_order = v.clone();
        }
        if let Some(v) = params.get("history") {
            history = v.clone();
        }
    }
    let policy_str = match &policy {
        JsonValue::Str(s) if POLICIES.contains(&s.as_str()) => s.clone(),
        other => {
            return Err(OrganError::value_error(format!(
                "未知 policy：{}（允许 {}）",
                other.py_repr(),
                POLICIES.join(", ")
            )))
        }
    };
    let deploy_order_str = match &deploy_order {
        JsonValue::Null => None,
        JsonValue::Str(s) if DEPLOY_ORDERS.contains(&s.as_str()) => Some(s.clone()),
        other => {
            return Err(OrganError::value_error(format!(
                "未知 deploy_order：{}（允许 {}）",
                other.py_repr(),
                DEPLOY_ORDERS.join(", ")
            )))
        }
    };
    let groups = match &history {
        JsonValue::Array(items) => items,
        _ => return Err(OrganError::value_error("params.history 必须是列表")),
    };
    let mut history_groups: Vec<Vec<JsonValue>> = Vec::new();
    for group in groups {
        match group {
            JsonValue::Array(items) => history_groups.push(items.clone()),
            _ => {
                return Err(OrganError::value_error(
                    "params.history 的每一项必须是差异列表",
                ))
            }
        }
    }
    if is_transitive(&policy_str) && history_groups.is_empty() {
        return Err(OrganError::value_error(format!(
            "{} 需要 history（至少一个历史版本）；不降级为单版本比较",
            policy_str
        )));
    }
    if !is_transitive(&policy_str) && !history_groups.is_empty() {
        return Err(OrganError::value_error(format!(
            "{} 不接受 history（只有 *-transitive 档使用历史版本）",
            policy_str
        )));
    }
    Ok(Settings {
        policy: policy_str,
        deploy_order: deploy_order_str,
        history: history_groups,
    })
}

struct Item {
    kind: String,
    format: String,
    stable_path: String,
    direction: Option<String>,
    detail: JsonValue,
    old: JsonValue,
    new: JsonValue,
    number: JsonValue,
}

fn normalize_differences(items: Option<&JsonValue>, label: &str) -> Result<Vec<Item>, OrganError> {
    let arr = match items {
        Some(JsonValue::Array(items)) => items,
        _ => return Err(OrganError::value_error(format!("{} 必须是列表", label))),
    };
    let mut out = Vec::with_capacity(arr.len());
    for (index, item) in arr.iter().enumerate() {
        if item.as_object().is_none() {
            return Err(OrganError::value_error(format!(
                "{}[{}] 必须是对象",
                label, index
            )));
        }
        let kind = match item.get("kind") {
            Some(JsonValue::Str(s)) => s.clone(),
            _ => {
                return Err(OrganError::value_error(format!(
                    "{}[{}].kind 必须是字符串",
                    label, index
                )))
            }
        };
        let format = match item.get("format") {
            Some(JsonValue::Str(s)) if FORMATS.contains(&s.as_str()) => s.clone(),
            _ => {
                return Err(OrganError::value_error(format!(
                    "{}[{}].format 必须是 {}",
                    label,
                    index,
                    FORMATS.join("/")
                )))
            }
        };
        let direction = match item.get("direction") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) if DIRECTIONS.contains(&s.as_str()) => Some(s.clone()),
            Some(other) => {
                return Err(OrganError::value_error(format!(
                    "{}[{}].direction 非法：{}",
                    label,
                    index,
                    other.py_repr()
                )))
            }
        };
        let stable_path = match item.get("stable_path") {
            Some(v) if v.truthy() => py_str(v),
            _ => String::new(),
        };
        out.push(Item {
            kind,
            format,
            stable_path,
            direction,
            detail: item.get("detail").cloned().unwrap_or(JsonValue::Null),
            old: item.get("old").cloned().unwrap_or(JsonValue::Null),
            new: item.get("new").cloned().unwrap_or(JsonValue::Null),
            number: item.get("number").cloned().unwrap_or(JsonValue::Null),
        });
    }
    Ok(out)
}

fn rule_of(item: &Item) -> Option<&'static str> {
    if item.kind == "field_added" {
        return if item.direction.as_deref() == Some("BACKWARD_OK") {
            Some("R3")
        } else {
            None
        };
    }
    kind_rule(&item.kind)
}

fn severity_of(item: &Item, rule_id: &str, policy: &str) -> &'static str {
    if allows(policy, item.direction.as_deref()) {
        return "non-breaking";
    }
    if let Some(sev) = severity_by_detail(rule_id, &item.detail) {
        return sev;
    }
    rule_meta(rule_id).0
}

fn format_evidence(
    rule_id: &str,
    fmt: &str,
    kind: &str,
    detail: &JsonValue,
) -> Option<&'static str> {
    if rule_id == "R4" {
        if kind == "enum_widened" {
            return map_get(
                &[
                    ("proto", "enum_value_added"),
                    ("avro", "symbol_added"),
                    ("jsonschema", "enum_list_widened"),
                ],
                fmt,
            )
            .or_else(|| evidence_slot("R4", fmt));
        }
        if kind == "enum_renumbered" {
            return map_get(
                &[
                    ("proto", "enum_value_renumbered"),
                    ("avro", "symbol_renumbered"),
                ],
                fmt,
            )
            .or_else(|| evidence_slot("R4", fmt));
        }
        if kind == "enum_changed" {
            return map_get(
                &[
                    ("avro", "symbol_set_changed"),
                    ("jsonschema", "enum_list_changed"),
                ],
                fmt,
            )
            .or_else(|| evidence_slot("R4", fmt));
        }
    }
    if rule_id == "R2" && detail.as_str() == Some("wire_compatible") {
        return Some("wire_compatible_type_change");
    }
    if rule_id == "R2" && detail.as_str() == Some("union_widened") {
        return Some("union_branch_added");
    }
    evidence_slot(rule_id, fmt)
}

fn repair_hint(rule_id: &str, item: &Item) -> String {
    match rule_meta(rule_id).1 {
        "reserve" => format!(
            "reserved {};   // 旧号永久保留，新字段用新号",
            if item.number.truthy() {
                py_str(&item.number)
            } else {
                "{number}".to_string()
            }
        ),
        "bump-and-version" => "保留旧字段/类型，新版本承载新语义".to_string(),
        "add-default" => "补 default（读侧兼容）".to_string(),
        "add-branch" => "保留旧分支，用 anyOf / 新成员兼容".to_string(),
        _ => String::new(),
    }
}

/// `_unique_paths`: suffix repeated paths with `#<n>` (1-based, per path).
fn unique_paths(entries: &[(&'static str, String)]) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for (_, path) in entries {
        match counts.iter_mut().find(|(p, _)| *p == path.as_str()) {
            Some(slot) => slot.1 += 1,
            None => counts.push((path.as_str(), 1)),
        }
    }
    let mut seen: Vec<(&str, usize)> = Vec::new();
    let mut paths = Vec::with_capacity(entries.len());
    for (_, path) in entries {
        let total = counts
            .iter()
            .find(|(p, _)| *p == path.as_str())
            .map(|(_, c)| *c)
            .unwrap_or(1);
        if total > 1 {
            let slot = match seen.iter_mut().find(|(p, _)| *p == path.as_str()) {
                Some(slot) => {
                    slot.1 += 1;
                    slot.1
                }
                None => {
                    seen.push((path.as_str(), 1));
                    1
                }
            };
            paths.push(format!("{}#{}", path, slot));
        } else {
            paths.push(path.clone());
        }
    }
    paths
}

fn judge(settings: &Settings, groups: &[Vec<Item>]) -> (&'static str, String) {
    if settings.policy == "none" {
        return ("compatible", String::new());
    }
    for group in groups {
        for item in group {
            if !allows(&settings.policy, item.direction.as_deref()) {
                return ("breaking", item.kind.clone());
            }
        }
    }
    ("compatible", String::new())
}

fn opt_str(value: Option<&str>) -> JsonValue {
    match value {
        Some(s) => JsonValue::str(s.to_string()),
        None => JsonValue::Null,
    }
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let settings = resolve_params(subject.get("params"))?;
    let differences = normalize_differences(subject.get("differences"), "differences")?;
    let mut history: Vec<Vec<Item>> = Vec::new();
    for (index, group) in settings.history.iter().enumerate() {
        let raw = JsonValue::Array(group.clone());
        history.push(normalize_differences(
            Some(&raw),
            &format!("history[{}]", index),
        )?);
    }
    let mut groups: Vec<Vec<Item>> = vec![differences];
    groups.extend(history);

    let mut records: Vec<Record> = Vec::new();
    let mut findings: Vec<(&'static str, &Item, &'static str)> = Vec::new();
    for group in &groups {
        for item in group {
            if let Some(rule_id) = rule_of(item) {
                let severity = severity_of(item, rule_id, &settings.policy);
                findings.push((rule_id, item, severity));
            }
        }
    }

    let rule_paths: Vec<(&'static str, String)> = findings
        .iter()
        .map(|(rule_id, item, _)| {
            (
                rule_for_organ(rule_id),
                if item.stable_path.is_empty() {
                    format!("<{}>", item.kind)
                } else {
                    item.stable_path.clone()
                },
            )
        })
        .collect();
    let paths = unique_paths(&rule_paths);
    for (path, (rule_id, item, severity)) in paths.iter().zip(findings.iter()) {
        let organ_rule = rule_for_organ(rule_id);
        let message = format!("{}：{}（{}）", rule_id, item.kind, severity);
        let evidence = ev(vec![
            ("rule_id", JsonValue::str(*rule_id)),
            ("kind", JsonValue::str(item.kind.clone())),
            ("detail", item.detail.clone()),
            ("format", JsonValue::str(item.format.clone())),
            ("stable_path", JsonValue::str(item.stable_path.clone())),
            ("direction", opt_str(item.direction.as_deref())),
            ("severity", JsonValue::str(*severity)),
            (
                "format_evidence",
                opt_str(format_evidence(
                    rule_id,
                    &item.format,
                    &item.kind,
                    &item.detail,
                )),
            ),
            ("repair_action", JsonValue::str(rule_meta(rule_id).1)),
            ("repair_hint", JsonValue::str(repair_hint(rule_id, item))),
            ("old", item.old.clone()),
            ("new", item.new.clone()),
            (
                "blast_radius",
                opt_str(blast_radius(settings.deploy_order.as_deref())),
            ),
        ]);
        records.push(rec(
            basis,
            organ_rule,
            severity_verdict(severity),
            &message,
            path,
            evidence,
        )?);
    }

    let mut formats: Vec<String> = groups
        .iter()
        .flat_map(|group| group.iter().map(|item| item.format.clone()))
        .collect();
    formats.sort();
    formats.dedup();
    for fmt in &formats {
        let mut nas: Vec<(&'static str, &'static str)> = not_applicable(fmt).to_vec();
        nas.sort_by_key(|(rule, _)| *rule);
        for (rule_id, reason) in nas {
            let evidence = ev(vec![
                ("rule_id", JsonValue::str(rule_id)),
                ("format", JsonValue::str(fmt.clone())),
                ("reason", JsonValue::str(reason)),
                ("severity", JsonValue::Null),
                ("blast_radius", JsonValue::Null),
            ]);
            records.push(rec(
                basis,
                rule_for_organ(rule_id),
                INFO,
                &format!("N/A：{}", reason),
                &format!("<na:{}:{}>", fmt, rule_id),
                evidence,
            )?);
        }
    }

    let (verdict, reason) = judge(&settings, &groups);
    let mut notes: Vec<JsonValue> = Vec::new();
    if settings.deploy_order.is_none() {
        notes.push(JsonValue::str(NOT_GIVEN_NOTE));
    }
    if verdict == "breaking" {
        let evidence = ev(vec![
            ("policy", JsonValue::str(settings.policy.clone())),
            ("verdict", JsonValue::str(verdict)),
            ("direction_reason", JsonValue::str(reason.clone())),
        ]);
        records.push(rec(
            basis,
            RULE_GATE,
            ERROR,
            &format!(
                "verdict=breaking：{} 方向不被 policy={} 接受",
                reason, settings.policy
            ),
            "<verdict>",
            evidence,
        )?);
    }

    let mut counts = [0i64; 3];
    for (_, _, severity) in &findings {
        match *severity {
            "breaking" => counts[0] += 1,
            "runtime-dependent" => counts[1] += 1,
            "non-breaking" => counts[2] += 1,
            _ => {}
        }
    }
    let counts_json = JsonValue::obj(vec![
        ("breaking", JsonValue::Int(counts[0])),
        ("runtime-dependent", JsonValue::Int(counts[1])),
        ("non-breaking", JsonValue::Int(counts[2])),
    ]);
    let message = format!(
        "verdict={} · policy={} · findings {}（breaking {} / runtime-dependent {} / non-breaking {}）",
        verdict,
        settings.policy,
        findings.len(),
        counts[0],
        counts[1],
        counts[2]
    );
    let evidence = ev(vec![
        ("verdict", JsonValue::str(verdict)),
        ("policy", JsonValue::str(settings.policy.clone())),
        (
            "deploy_order",
            match &settings.deploy_order {
                Some(s) => JsonValue::str(s.clone()),
                None => JsonValue::Null,
            },
        ),
        (
            "blast_radius",
            opt_str(blast_radius(settings.deploy_order.as_deref())),
        ),
        ("notes", JsonValue::Array(notes)),
        ("counts", counts_json),
    ]);
    records.push(rec(
        basis,
        RULE_SUMMARY,
        INFO,
        &message,
        "<summary>",
        evidence,
    )?);
    Ok(records)
}
