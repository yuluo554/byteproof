//! coverage-diff 判定面（§六.2 / §六.3）：cmapset 三分类、兜底建议、闭包计数。
//! 1:1 port of `subset_audit/core.py` coverage functions.

use super::common::*;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};

pub struct Classified {
    pub ok: Vec<i64>,
    pub missing: Vec<i64>,
    pub lost: Vec<i64>,
}

/// 真实覆盖码位：映射到 .notdef 的视为缺（§六.2）。
pub fn codepoints(selected: &JsonValue) -> Result<Vec<i64>, OrganError> {
    let mut out: Vec<i64> = Vec::new();
    if !selected.truthy() {
        return Ok(out);
    }
    let pairs = match selected {
        JsonValue::Object(pairs) => pairs,
        _ => {
            return Err(OrganError::input(
                "AttributeError",
                "cmap 必须是以码位为键的对象",
            ))
        }
    };
    for (key, glyph) in pairs {
        let name = match glyph {
            JsonValue::Str(s) => py_strip(s).to_string(),
            v if !v.truthy() => String::new(),
            other => py_strip(&py_str(other)).to_string(),
        };
        if NOTDEF_NAMES.contains(&name.as_str()) {
            continue;
        }
        let bytes = key.as_bytes();
        let hex = bytes.len() >= 2 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X');
        let cp = if hex {
            parse_int_str(key, 16)?
        } else {
            parse_int_str(key, 10)?
        };
        if !out.contains(&cp) {
            out.push(cp);
        }
    }
    Ok(out)
}

/// 三分类（§六.2）：均码位升序。
pub fn classify(required: &[i64], source: &[i64], subset: Option<&[i64]>) -> Classified {
    let mut req: Vec<i64> = required.to_vec();
    req.sort_unstable();
    req.dedup();
    let mut out = Classified {
        ok: Vec::new(),
        missing: Vec::new(),
        lost: Vec::new(),
    };
    for cp in req {
        if !source.contains(&cp) {
            out.missing.push(cp);
            continue;
        }
        match subset {
            None => out.ok.push(cp),
            Some(sub) => {
                if sub.contains(&cp) {
                    out.ok.push(cp);
                } else {
                    out.lost.push(cp);
                }
            }
        }
    }
    out
}

/// 回退链建议（仅建议，不改判定）：按分区归组报子集可提供数量。
pub fn fallback_hint(lost: &[i64], subset_cps: &[i64]) -> JsonValue {
    let mut lost_set: Vec<i64> = lost.to_vec();
    lost_set.sort_unstable();
    lost_set.dedup();
    if lost_set.is_empty() {
        return JsonValue::Array(Vec::new());
    }
    let mut blocks: Vec<&'static str> = Vec::new();
    for cp in &lost_set {
        let b = block_of(*cp);
        if !blocks.contains(&b) {
            blocks.push(b);
        }
    }
    blocks.sort_unstable();
    let hints: Vec<JsonValue> = blocks
        .iter()
        .map(|block| {
            let lost_n = lost_set
                .iter()
                .filter(|cp| block_of(**cp) == *block)
                .count();
            let avail = subset_cps
                .iter()
                .filter(|cp| block_of(**cp) == *block)
                .count();
            JsonValue::obj(vec![
                ("block", JsonValue::str(*block)),
                ("lost", JsonValue::Int(lost_n as i64)),
                ("subset_available_in_block", JsonValue::Int(avail as i64)),
            ])
        })
        .collect();
    JsonValue::Array(hints)
}

fn evidence_cp(
    cp: i64,
    source_covered: bool,
    subset_covered: Option<bool>,
) -> Vec<(String, JsonValue)> {
    vec![
        ("codepoint".to_string(), JsonValue::str(u_fmt(cp))),
        ("block".to_string(), JsonValue::str(block_of(cp))),
        (
            "source_covered".to_string(),
            JsonValue::Bool(source_covered),
        ),
        (
            "subset_covered".to_string(),
            match subset_covered {
                Some(b) => JsonValue::Bool(b),
                None => JsonValue::Null,
            },
        ),
    ]
}

/// §六.2：每码位一条 finding；`MISSING_IN_SOURCE` 级别随 strict_source 变。
pub fn coverage_findings(
    result: &Classified,
    subset_cps: &[i64],
    subset_present: bool,
    strict_source: bool,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let missing_severity = if strict_source { "error" } else { "warn" };
    for cp in &result.missing {
        out.push(Finding {
            module: "coverage-diff",
            code: CODE_MISSING.to_string(),
            severity: missing_severity,
            primary_key: u_fmt(*cp),
            message: format!(
                "需求字符 {} 在原字体里没有真实覆盖（映射到 .notdef 视同缺失）",
                u_fmt(*cp)
            ),
            evidence: evidence_cp(
                *cp,
                false,
                if !subset_present {
                    None
                } else {
                    Some(subset_cps.contains(cp))
                },
            ),
            spec_ref: COVERAGE_SPEC_REF.to_string(),
        });
    }
    for cp in &result.lost {
        out.push(Finding {
            module: "coverage-diff",
            code: CODE_LOST.to_string(),
            severity: "error",
            primary_key: u_fmt(*cp),
            message: format!(
                "需求字符 {} 原字体有覆盖、子集产物丢失（静默丢字）",
                u_fmt(*cp)
            ),
            evidence: evidence_cp(*cp, true, Some(false)),
            spec_ref: COVERAGE_SPEC_REF.to_string(),
        });
    }
    out
}

/// §六.2.1：闭包只计数、不产 finding。
fn closure_summary(
    required0: &[i64],
    source_cps: &[i64],
    subset_cps: &[i64],
    subset_present: bool,
) -> Result<JsonValue, OrganError> {
    let (_closed, added) = closure(required0)?;
    let missing = added.iter().filter(|cp| !source_cps.contains(cp)).count();
    let lost = if subset_present {
        added
            .iter()
            .filter(|cp| source_cps.contains(cp) && !subset_cps.contains(cp))
            .count()
    } else {
        0
    };
    let added_json: Vec<JsonValue> = added.iter().map(|cp| JsonValue::str(u_fmt(*cp))).collect();
    Ok(JsonValue::obj(vec![
        ("added", JsonValue::Array(added_json)),
        ("added_codepoints", JsonValue::Int(added.len() as i64)),
        ("missing_in_source", JsonValue::Int(missing as i64)),
        ("lost_in_subset", JsonValue::Int(lost as i64)),
    ]))
}

fn stat_get(stats: &JsonValue, key: &str) -> Option<JsonValue> {
    stats.get(key).cloned()
}

/// 覆盖差集：返回 `(findings, skips, summary)`。
pub fn evaluate_coverage(
    required0: &[i64],
    source_cmap: &JsonValue,
    subset_cmap: Option<&JsonValue>,
    strict_source: bool,
    source_facts: &JsonValue,
    subset_facts: &JsonValue,
) -> Result<Outcome, OrganError> {
    let subset_present = subset_cmap.is_some();
    let mut skips: Vec<Skip> = Vec::new();
    let empty = JsonValue::Object(Vec::new());
    let source_stats: JsonValue = if source_facts.truthy() {
        source_facts.clone()
    } else {
        empty.clone()
    };
    let subset_stats: JsonValue = if subset_facts.truthy() {
        subset_facts.clone()
    } else {
        empty
    };
    let sides: [(&str, Option<&JsonValue>); 2] = [
        ("source", Some(&source_stats)),
        (
            "subset",
            if subset_present {
                Some(&subset_stats)
            } else {
                None
            },
        ),
    ];
    for (side, stats) in sides {
        let reason = match stats.and_then(|s| s.get("reason")) {
            Some(v) if v.truthy() => py_str(v),
            _ => String::new(),
        };
        if !reason.is_empty() {
            let subtables = stat_get(stats.unwrap_or(&JsonValue::Null), "subtables")
                .filter(|v| !v.is_null())
                .map(|v| v.py_repr())
                .unwrap_or_else(|| "[]".to_string());
            let why = if reason == REASON_NO_CMAP_TABLE {
                "字体没有 cmap 表"
            } else {
                "cmap 表里没有 Unicode 子表（如仅 (1,0)/format 0）"
            };
            skips.push(Skip {
                module: "coverage-diff",
                reason,
                detail: format!("{}: {}；subtables={}", side, why, subtables),
            });
        }
    }
    if !skips.is_empty() {
        return Ok(Outcome {
            findings: Vec::new(),
            skips,
            summary: empty_summary(),
        });
    }

    let source_cps = codepoints(source_cmap)?;
    let subset_cps: Option<Vec<i64>> = match subset_cmap {
        Some(v) => Some(codepoints(v)?),
        None => None,
    };
    let result = classify(required0, &source_cps, subset_cps.as_deref());
    let subset_list: Vec<i64> = subset_cps.clone().unwrap_or_default();
    let findings = coverage_findings(&result, &subset_list, subset_present, strict_source);

    let u_list = |cps: &[i64]| -> Vec<JsonValue> {
        cps.iter().map(|cp| JsonValue::str(u_fmt(*cp))).collect()
    };
    let mut counts: Vec<(String, JsonValue)> = Vec::new();
    let mut blocks: Vec<(String, JsonValue)> = Vec::new();
    for key in CATEGORIES {
        let list = match key {
            "OK" => &result.ok,
            "MISSING_IN_SOURCE" => &result.missing,
            _ => &result.lost,
        };
        counts.push((key.to_string(), JsonValue::Int(list.len() as i64)));
        blocks.push((key.to_string(), block_counts(list)));
    }

    let mut cmap: Vec<(String, JsonValue)> = Vec::new();
    cmap.push((
        "source_chosen".to_string(),
        stat_get(&source_stats, "chosen").unwrap_or(JsonValue::Array(Vec::new())),
    ));
    cmap.push((
        "source_subtables".to_string(),
        stat_get(&source_stats, "subtables").unwrap_or(JsonValue::Array(Vec::new())),
    ));
    if subset_present {
        cmap.push((
            "subset_chosen".to_string(),
            stat_get(&subset_stats, "chosen").unwrap_or(JsonValue::Array(Vec::new())),
        ));
        cmap.push((
            "subset_subtables".to_string(),
            stat_get(&subset_stats, "subtables").unwrap_or(JsonValue::Array(Vec::new())),
        ));
    }

    let summary = JsonValue::obj(vec![
        (
            "required",
            JsonValue::obj(vec![
                ("count", JsonValue::Int(required0.len() as i64)),
                ("blocks", block_counts(required0)),
            ]),
        ),
        (
            "coverage",
            JsonValue::obj(vec![
                ("OK", JsonValue::Array(u_list(&result.ok))),
                (
                    "MISSING_IN_SOURCE",
                    JsonValue::Array(u_list(&result.missing)),
                ),
                ("LOST_IN_SUBSET", JsonValue::Array(u_list(&result.lost))),
                ("counts", JsonValue::Object(counts)),
                ("blocks", JsonValue::Object(blocks)),
            ]),
        ),
        (
            "closure",
            closure_summary(required0, &source_cps, &subset_list, subset_present)?,
        ),
        (
            "fallback_hint",
            fallback_hint(
                &result.lost,
                if subset_present { &subset_list } else { &[] },
            ),
        ),
        ("cmap", JsonValue::Object(cmap)),
        ("strict_source", JsonValue::Bool(strict_source)),
        ("subset_present", JsonValue::Bool(subset_present)),
    ]);
    Ok(Outcome {
        findings,
        skips: Vec::new(),
        summary,
    })
}
