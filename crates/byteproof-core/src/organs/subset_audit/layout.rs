//! layout-survival 判定面（§六.5）：三元组差集、连字码位差分、计数与直方图。
//! 1:1 port of `subset_audit/core.py` layout functions.

use super::common::*;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use std::collections::BTreeMap;

/// `flat[tag]` with a missing key treated like `None`.
fn tag_value(flat: &JsonValue, tag: &str) -> JsonValue {
    match flat.get(tag) {
        Some(v) if !v.is_null() => v.clone(),
        _ => JsonValue::Null,
    }
}

fn u_list(cps: &[i64]) -> Vec<String> {
    cps.iter().map(|cp| u_fmt(*cp)).collect()
}

fn triple_field(triple: &JsonValue, idx: usize) -> String {
    triple.get_idx(idx).map(py_str).unwrap_or_default()
}

fn triples_of(entry: &JsonValue) -> Vec<JsonValue> {
    match entry.get("triples") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// §六.5.3：四元组差集，每个丢失的三元组一条。
fn feature_lost_findings(source_flat: &JsonValue, subset_flat: &JsonValue) -> Vec<Finding> {
    let mut out = Vec::new();
    for table_tag in LAYOUT_TAGS {
        let src = tag_value(source_flat, table_tag);
        if src.is_null() {
            continue;
        }
        let sub_entry = tag_value(subset_flat, table_tag);
        let out_set: Vec<JsonValue> = if sub_entry.truthy() {
            triples_of(&sub_entry)
        } else {
            Vec::new()
        };
        for triple in triples_of(&src) {
            if out_set.contains(&triple) {
                continue;
            }
            let script = triple_field(&triple, 0);
            let langsys = triple_field(&triple, 1);
            let feature = triple_field(&triple, 2);
            out.push(Finding {
                module: "layout-survival",
                code: CODE_FEATURE_LOST.to_string(),
                severity: "error",
                primary_key: format!("{}/{}/{}/{}", table_tag, script, langsys, feature),
                message: format!(
                    "{} 的 {}/{} 布局三元组在产物里消失（原字体存在）",
                    table_tag, script, langsys
                ),
                evidence: vec![
                    ("table".to_string(), JsonValue::str(table_tag)),
                    ("script".to_string(), JsonValue::str(script)),
                    ("langsys".to_string(), JsonValue::str(langsys)),
                    ("feature".to_string(), JsonValue::str(feature)),
                    ("source_present".to_string(), JsonValue::Bool(true)),
                    ("subset_present".to_string(), JsonValue::Bool(false)),
                ],
                spec_ref: LAYOUT_SPEC_REF.to_string(),
            });
        }
    }
    out
}

/// `{inputs_codepoints: (glyph, state)}` —— 同输入序列保留首次。
fn ligature_index(
    flat: Option<&JsonValue>,
) -> Result<BTreeMap<Vec<i64>, (JsonValue, JsonValue)>, OrganError> {
    let mut index: BTreeMap<Vec<i64>, (JsonValue, JsonValue)> = BTreeMap::new();
    let flat = match flat {
        None => return Ok(index),
        Some(v) if v.is_null() => return Ok(index),
        Some(v) => v,
    };
    let rows = match flat.get("ligature_index") {
        Some(JsonValue::Array(rows)) => rows.clone(),
        _ => return Ok(index),
    };
    for row in rows {
        let inputs = match row.get("inputs") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        let mut key: Vec<i64> = Vec::new();
        for cp in &inputs {
            key.push(py_int(cp)?);
        }
        let glyph = row.get("glyph").cloned().unwrap_or(JsonValue::Null);
        let state = row.get("state").cloned().unwrap_or(JsonValue::Null);
        index.entry(key).or_insert((glyph, state));
    }
    Ok(index)
}

/// 连字规则归属 feature 标签（含 `liga` 取 liga，否则首个）。
fn ligature_feature(flat: &JsonValue) -> String {
    match flat.get("ligature_features") {
        Some(JsonValue::Array(labels)) if !labels.is_empty() => {
            if labels.iter().any(|v| v.as_str() == Some("liga")) {
                return "liga".to_string();
            }
            py_str(&labels[0])
        }
        Some(JsonValue::Str(s)) if !s.is_empty() => {
            if s.contains("liga") {
                "liga".to_string()
            } else {
                s.chars().next().map(|c| c.to_string()).unwrap_or_default()
            }
        }
        _ => "-".to_string(),
    }
}

/// §六.5.4 改名判定：两侧都 placeholder **不算**改名。
fn is_renamed(src: &(JsonValue, JsonValue), sub: &(JsonValue, JsonValue)) -> bool {
    let src_state = src.1.as_str();
    let sub_state = sub.1.as_str();
    if src_state == Some("named") && sub_state == Some("placeholder") {
        return true;
    }
    if src_state == Some("named") && sub_state == Some("named") {
        return src.0 != sub.0;
    }
    false
}

/// §六.5.4：连字规则差分（LOST 优先于 RENAMED，互斥）。
fn ligature_findings(
    source_flat: &JsonValue,
    subset_flat: &JsonValue,
) -> Result<(Vec<Finding>, i64, i64), OrganError> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut renamed = 0i64;
    let mut lost = 0i64;
    for table_tag in LAYOUT_TAGS {
        let src = tag_value(source_flat, table_tag);
        if src.is_null()
            || !src
                .get("ligature_index")
                .map(|v| v.truthy())
                .unwrap_or(false)
        {
            continue;
        }
        let sub = tag_value(subset_flat, table_tag);
        let src_index = ligature_index(Some(&src))?;
        let sub_index = ligature_index(Some(&sub))?;
        if src_index.is_empty() {
            continue;
        }
        let feature = ligature_feature(&src);
        for (inputs_cps, target_src) in &src_index {
            let joined = u_list(inputs_cps).join("+");
            let key = format!("{}/{}/{}", table_tag, feature, joined);
            let inputs_json: Vec<JsonValue> =
                u_list(inputs_cps).into_iter().map(JsonValue::Str).collect();
            match sub_index.get(inputs_cps) {
                None => {
                    lost += 1;
                    findings.push(Finding {
                        module: "layout-survival",
                        code: CODE_LIGATURE_LOST.to_string(),
                        severity: "error",
                        primary_key: key,
                        message: format!("{} 连字规则 {} 在产物里消失", table_tag, joined),
                        evidence: vec![
                            ("table".to_string(), JsonValue::str(table_tag)),
                            ("feature".to_string(), JsonValue::str(feature.clone())),
                            ("inputs".to_string(), JsonValue::Array(inputs_json)),
                            ("ligature_source_glyph".to_string(), target_src.0.clone()),
                            ("ligature_source_state".to_string(), target_src.1.clone()),
                            ("ligature_subset_glyph".to_string(), JsonValue::Null),
                        ],
                        spec_ref: LAYOUT_SPEC_REF.to_string(),
                    });
                }
                Some(target_out) => {
                    if is_renamed(target_src, target_out) {
                        renamed += 1;
                        findings.push(Finding {
                            module: "layout-survival",
                            code: CODE_LIGATURE_RENAMED.to_string(),
                            severity: "warn",
                            primary_key: key,
                            message: format!(
                                "{} 连字规则 {} 仍生效，但目标字形改名（{} → {}）",
                                table_tag,
                                joined,
                                py_str(&target_src.0),
                                py_str(&target_out.0)
                            ),
                            evidence: vec![
                                ("table".to_string(), JsonValue::str(table_tag)),
                                ("feature".to_string(), JsonValue::str(feature.clone())),
                                ("inputs".to_string(), JsonValue::Array(inputs_json)),
                                ("ligature_source_glyph".to_string(), target_src.0.clone()),
                                ("ligature_source_state".to_string(), target_src.1.clone()),
                                ("ligature_subset_glyph".to_string(), target_out.0.clone()),
                                ("ligature_subset_state".to_string(), target_out.1.clone()),
                            ],
                            spec_ref: LAYOUT_SPEC_REF.to_string(),
                        });
                    }
                }
            }
        }
    }
    Ok((findings, lost, renamed))
}

/// §六.5.2 的四个计数 + 直方图，按固定键序。
fn counts(entry: &JsonValue) -> JsonValue {
    if entry.is_null() {
        return JsonValue::obj(vec![
            ("present", JsonValue::Bool(false)),
            ("lookups", JsonValue::Int(0)),
            ("subtables_raw", JsonValue::Int(0)),
            ("subtables_naive", JsonValue::Int(0)),
            ("extension_lookups", JsonValue::Int(0)),
            ("subtable_types", JsonValue::Object(Vec::new())),
            ("ligature_rules_raw", JsonValue::Int(0)),
            ("ligature_rules_naive", JsonValue::Int(0)),
            ("feature_variations", JsonValue::Int(0)),
        ]);
    }
    let mut types: Vec<(String, JsonValue)> = match entry.get("subtable_types") {
        Some(JsonValue::Object(pairs)) => {
            pairs.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        }
        _ => Vec::new(),
    };
    types.sort_by(|a, b| a.0.cmp(&b.0));
    let field = |key: &str| entry.get(key).cloned().unwrap_or(JsonValue::Null);
    JsonValue::obj(vec![
        ("present", JsonValue::Bool(true)),
        ("lookups", field("lookups")),
        ("subtables_raw", field("subtables_raw")),
        ("subtables_naive", field("subtables_naive")),
        ("extension_lookups", field("extension_lookups")),
        ("subtable_types", JsonValue::Object(types)),
        ("ligature_rules_raw", field("ligature_rules_raw")),
        ("ligature_rules_naive", field("ligature_rules_naive")),
        ("feature_variations", field("feature_variations")),
    ])
}

fn triple_summary(flat: &JsonValue) -> JsonValue {
    let mut pairs: Vec<(String, JsonValue)> = Vec::new();
    for tag in LAYOUT_TAGS {
        let value = flat.get(tag);
        let present = matches!(value, Some(v) if !v.is_null());
        let count = if present {
            value.map(|v| triples_of(v).len()).unwrap_or(0)
        } else {
            0
        };
        pairs.push((
            tag.to_string(),
            JsonValue::obj(vec![
                ("present", JsonValue::Bool(present)),
                ("count", JsonValue::Int(count as i64)),
            ]),
        ));
    }
    JsonValue::Object(pairs)
}

/// §六.5.2 的 kept/lost（跨两侧四元组量）。
fn triple_delta(source_flat: &JsonValue, subset_flat: &JsonValue) -> (i64, i64) {
    let mut lost = 0i64;
    let mut kept = 0i64;
    for tag in LAYOUT_TAGS {
        let src = tag_value(source_flat, tag);
        if src.is_null() {
            continue;
        }
        let mut src_set: Vec<JsonValue> = Vec::new();
        for triple in triples_of(&src) {
            if !src_set.contains(&triple) {
                src_set.push(triple);
            }
        }
        let sub_entry = tag_value(subset_flat, tag);
        let mut out_set: Vec<JsonValue> = Vec::new();
        if !sub_entry.is_null() {
            for triple in triples_of(&sub_entry) {
                if !out_set.contains(&triple) {
                    out_set.push(triple);
                }
            }
        }
        for triple in &src_set {
            if out_set.iter().any(|t| t == triple) {
                kept += 1;
            } else {
                lost += 1;
            }
        }
    }
    (lost, kept)
}

/// 布局保真判定（旧仓 `_compare`；字体对象摊平由输入层完成）。
pub fn compare_layout(
    source_flat: &JsonValue,
    subset_flat: &JsonValue,
) -> Result<Outcome, OrganError> {
    let src_gsub = tag_value(source_flat, "GSUB");
    let src_gpos = tag_value(source_flat, "GPOS");
    let sub_gsub = tag_value(subset_flat, "GSUB");
    let sub_gpos = tag_value(subset_flat, "GPOS");
    let src_has = !src_gsub.is_null() || !src_gpos.is_null();
    let sub_has = !sub_gsub.is_null() || !sub_gpos.is_null();

    if !src_has && !sub_has {
        return Ok(Outcome {
            findings: Vec::new(),
            skips: vec![Skip {
                module: "layout-survival",
                reason: REASON_NO_TABLES.to_string(),
                detail: "source: 无 GSUB/GPOS；subset: 无 GSUB/GPOS".to_string(),
            }],
            summary: empty_summary(),
        });
    }

    let mut skips: Vec<Skip> = Vec::new();
    if !src_has || !sub_has {
        let side = if !src_has { "source" } else { "subset" };
        skips.push(Skip {
            module: "layout-survival",
            reason: REASON_ONE_SIDE.to_string(),
            detail: format!(
                "{}: 该侧没有 GSUB/GPOS（另一侧有）→ 全量丢失去重报，不放弃整份判定",
                side
            ),
        });
    }

    let mut findings = feature_lost_findings(source_flat, subset_flat);
    let (lig_findings, lig_lost, lig_renamed) = ligature_findings(source_flat, subset_flat)?;
    findings.extend(lig_findings);
    let (lost_triples, kept_triples) = triple_delta(source_flat, subset_flat);

    let summary = JsonValue::obj(vec![(
        "layout",
        JsonValue::obj(vec![
            ("spec_ref", JsonValue::str(LAYOUT_SPEC_REF)),
            ("ligature_scope", JsonValue::str(LIGATURE_SCOPE_ALL)),
            (
                "source",
                JsonValue::obj(vec![
                    ("gsub", counts(&src_gsub)),
                    ("gpos", counts(&src_gpos)),
                    ("triples", triple_summary(source_flat)),
                ]),
            ),
            (
                "subset",
                JsonValue::obj(vec![
                    ("gsub", counts(&sub_gsub)),
                    ("gpos", counts(&sub_gpos)),
                    ("triples", triple_summary(subset_flat)),
                ]),
            ),
            (
                "kept",
                JsonValue::obj(vec![("triples", JsonValue::Int(kept_triples))]),
            ),
            (
                "lost",
                JsonValue::obj(vec![
                    ("triples", JsonValue::Int(lost_triples)),
                    ("ligature_rules", JsonValue::Int(lig_lost)),
                    ("ligature_renamed", JsonValue::Int(lig_renamed)),
                ]),
            ),
        ]),
    )]);
    Ok(Outcome {
        findings,
        skips,
        summary,
    })
}
