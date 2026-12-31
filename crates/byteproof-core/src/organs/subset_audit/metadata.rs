//! metadata 判定面（§六.9）：name 存活三分类、码页 bit0、Unicode 位域只判过度、
//! maxp 独立量、首末码位。1:1 port of `subset_audit/core.py` + `api._metadata`.

use super::common::*;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};

/// `unicode_ranges[bit]` → ranges（`None` when out of range / absent）。
fn range_table_entry(bit: i64, unicode_ranges: &[JsonValue]) -> Option<Vec<(i64, i64)>> {
    if bit < 0 || bit as usize >= unicode_ranges.len() {
        return None;
    }
    let mut out: Vec<(i64, i64)> = Vec::new();
    if let Some(rows) = unicode_ranges[bit as usize].as_array() {
        for row in rows {
            if let Some(pair) = row.get_idx(1).and_then(|v| v.as_array()) {
                if pair.len() >= 2 {
                    let lo = py_int(&pair[0]).unwrap_or(0);
                    let hi = py_int(&pair[1]).unwrap_or(0);
                    out.push((lo, hi));
                }
            }
        }
    }
    Some(out)
}

/// 该位是否**行为型**（§六.9.3：全部区间都落在代理区）。
pub fn is_behavioral_bit(bit: i64, unicode_ranges: &[JsonValue]) -> bool {
    let ranges = match range_table_entry(bit, unicode_ranges) {
        Some(r) if !r.is_empty() => r,
        _ => return false,
    };
    ranges.iter().all(|(lo, hi)| 0xD800 <= *lo && *hi <= 0xDFFF)
}

fn cp_le(cp: &JsonValue, bound: f64) -> bool {
    num_of(cp).map(|n| n <= bound).unwrap_or(false)
}

fn bit_satisfied(bit: i64, cps: &[JsonValue], unicode_ranges: &[JsonValue]) -> bool {
    if is_behavioral_bit(bit, unicode_ranges) {
        return cps
            .iter()
            .any(|cp| num_of(cp).map(|n| n > 65535.0).unwrap_or(false));
    }
    let ranges = match range_table_entry(bit, unicode_ranges) {
        Some(r) if !r.is_empty() => r,
        _ => return false,
    };
    for (lo, hi) in ranges {
        for cp in cps {
            if let Some(n) = num_of(cp) {
                if (lo as f64) <= n && n <= (hi as f64) {
                    return true;
                }
            }
        }
    }
    false
}

fn bits_of(os2: &JsonValue) -> Vec<i64> {
    let mut bits: Vec<i64> = Vec::new();
    if let Some(JsonValue::Array(items)) = os2.get("unicode_range_bits") {
        for v in items {
            bits.push(py_int(v).unwrap_or(0));
        }
    }
    bits.sort_unstable();
    bits
}

fn int_array(values: &[i64]) -> JsonValue {
    JsonValue::Array(values.iter().map(|v| JsonValue::Int(*v)).collect())
}

/// §六.9.3：置位但 cmap 无该块码位 → warn（只判过度）。
pub fn unicode_range_findings(
    os2: &JsonValue,
    cps: &[JsonValue],
    unicode_ranges: &[JsonValue],
) -> (Vec<Finding>, Vec<i64>) {
    let bits = bits_of(os2);
    let mut unknown: Vec<i64> = Vec::new();
    let mut out: Vec<Finding> = Vec::new();
    for bit in bits {
        if range_table_entry(bit, unicode_ranges).is_none() {
            unknown.push(bit);
            continue;
        }
        if bit_satisfied(bit, cps, unicode_ranges) {
            continue;
        }
        let behavioral = is_behavioral_bit(bit, unicode_ranges);
        let blocks: Vec<JsonValue> =
            match unicode_ranges.get(bit as usize).and_then(|v| v.as_array()) {
                Some(rows) => rows
                    .iter()
                    .map(|row| JsonValue::str(row.get_idx(0).map(py_str).unwrap_or_default()))
                    .collect(),
                None => Vec::new(),
            };
        out.push(Finding {
            module: "metadata",
            code: CODE_UNICODE_OVER.to_string(),
            severity: "warn",
            primary_key: format!("ur:bit{}", bit),
            message: format!(
                "ulUnicodeRange 第 {} 位置位，但 cmap 在该位声明的 {} 里没有任何码位",
                bit,
                if behavioral {
                    "非 BMP 码位"
                } else {
                    "Unicode 块"
                }
            ),
            evidence: vec![
                ("bit".to_string(), JsonValue::Int(bit)),
                ("declared".to_string(), JsonValue::Bool(true)),
                ("covered_codepoints".to_string(), JsonValue::Int(0)),
                ("behavioral".to_string(), JsonValue::Bool(behavioral)),
                ("blocks".to_string(), JsonValue::Array(blocks)),
            ],
            spec_ref: METADATA_SPEC_REF.to_string(),
        });
    }
    (out, unknown)
}

/// declared / over_declared / under_declared 三个量都报（**只判过度**）。
pub fn unicode_range_summary(
    os2: &JsonValue,
    cps: &[JsonValue],
    unicode_ranges: &[JsonValue],
) -> JsonValue {
    let bits = bits_of(os2);
    let over: Vec<i64> = bits
        .iter()
        .filter(|b| {
            range_table_entry(**b, unicode_ranges).is_some()
                && !bit_satisfied(**b, cps, unicode_ranges)
        })
        .cloned()
        .collect();
    let mut covered: Vec<i64> = Vec::new();
    for bit in 0..(unicode_ranges.len() as i64) {
        if bit_satisfied(bit, cps, unicode_ranges) && !covered.contains(&bit) {
            covered.push(bit);
        }
    }
    covered.sort_unstable();
    let under: Vec<i64> = covered
        .iter()
        .filter(|b| !bits.contains(b))
        .cloned()
        .collect();
    JsonValue::obj(vec![
        ("declared", int_array(&bits)),
        ("over_declared", int_array(&over)),
        ("under_declared", int_array(&under)),
        ("declared_empty", JsonValue::Bool(bits.is_empty())),
    ])
}

/// **只判 bit0**（§六.9.2）。
pub fn codepage_findings(os2: &JsonValue, cps: &[JsonValue]) -> Vec<Finding> {
    let has_bit0 = match os2.get("codepage_bits") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .any(|b| num_of(b).map(|n| n == 0.0).unwrap_or(false)),
        _ => false,
    };
    if !has_bit0 {
        return Vec::new();
    }
    if cps.iter().any(|cp| cp_le(cp, LATIN1_HI as f64)) {
        return Vec::new();
    }
    vec![Finding {
        module: "metadata",
        code: CODE_CODEPAGE_LATIN1.to_string(),
        severity: "error",
        primary_key: "cp1:latin1".to_string(),
        message: "ulCodePageRange1 bit0 声明支持 Latin-1，但 cmap 里没有任何 U+0000–U+00FF 码位\
（fontTools 的 recalcCodePageRanges 在无码页可用时回退置 bit0）"
            .to_string(),
        evidence: vec![
            (
                "ulCodePageRange1".to_string(),
                os2.get("ulCodePageRange1")
                    .cloned()
                    .unwrap_or_else(|| JsonValue::str("0x00000001")),
            ),
            ("claims_latin1".to_string(), JsonValue::Bool(true)),
            ("latin1_codepoints".to_string(), JsonValue::Int(0)),
            (
                "codepoints_total".to_string(),
                JsonValue::Int(cps.len() as i64),
            ),
        ],
        spec_ref: CODEPAGE_LATIN1_SPEC_REF.to_string(),
    }]
}

/// §六.9.4：`maxp.numGlyphs` vs 独立量（loca / CFF CharStrings）。
pub fn maxp_findings(
    declared: Option<&JsonValue>,
    measured: Option<&JsonValue>,
) -> Result<(Vec<Finding>, Option<JsonValue>), OrganError> {
    let measured_val = match measured {
        Some(v) if !v.is_null() => v,
        _ => return Ok((Vec::new(), None)),
    };
    let declared_val = match declared {
        Some(v) if !v.is_null() => v,
        _ => return Ok((Vec::new(), Some(measured_val.clone()))),
    };
    let declared_i = py_int(declared_val)?;
    let measured_i = py_int(measured_val)?;
    if num_of(measured_val)
        .map(|m| m == declared_i as f64)
        .unwrap_or(false)
    {
        return Ok((Vec::new(), Some(measured_val.clone())));
    }
    let finding = Finding {
        module: "metadata",
        code: CODE_MAXP_MISMATCH.to_string(),
        severity: "error",
        primary_key: "maxp".to_string(),
        message: format!(
            "maxp.numGlyphs = {}，但轮廓表的独立字形计数 = {}",
            declared_i, measured_i
        ),
        evidence: vec![
            ("numGlyphs".to_string(), JsonValue::Int(declared_i)),
            ("measured".to_string(), JsonValue::Int(measured_i)),
        ],
        spec_ref: METADATA_SPEC_REF.to_string(),
    };
    Ok((vec![finding], Some(measured_val.clone())))
}

/// §六.9.5：只判“没覆盖住”方向；`0xFFFF` 是哨兵。
pub fn char_index_findings(os2: &JsonValue, cps: &[JsonValue]) -> Result<Vec<Finding>, OrganError> {
    let mut bmp: Vec<i64> = cps
        .iter()
        .filter_map(num_of)
        .filter(|n| *n <= BMP_MAX as f64)
        .map(|n| n as i64)
        .collect();
    if bmp.is_empty() {
        return Ok(Vec::new());
    }
    bmp.sort_unstable();
    let lo = bmp[0];
    let hi = bmp[bmp.len() - 1];
    let first = match os2.get("usFirstCharIndex") {
        Some(v) => py_int(v)?,
        None => 0xFFFF,
    };
    let last = match os2.get("usLastCharIndex") {
        Some(v) => py_int(v)?,
        None => 0xFFFF,
    };
    let mut out: Vec<Finding> = Vec::new();
    if first != 0xFFFF && lo < first {
        out.push(Finding {
            module: "metadata",
            code: CODE_CHAR_INDEX.to_string(),
            severity: "warn",
            primary_key: "usFirstCharIndex".to_string(),
            message: format!(
                "usFirstCharIndex = {}，但 cmap 里存在更低的 BMP 码位 {}",
                hex4_fmt(first),
                u_fmt(lo)
            ),
            evidence: vec![
                ("field".to_string(), JsonValue::str("usFirstCharIndex")),
                ("declared".to_string(), JsonValue::str(hex4_fmt(first))),
                ("measured_min".to_string(), JsonValue::str(u_fmt(lo))),
            ],
            spec_ref: METADATA_SPEC_REF.to_string(),
        });
    }
    if last != 0xFFFF && hi > last {
        out.push(Finding {
            module: "metadata",
            code: CODE_CHAR_INDEX.to_string(),
            severity: "warn",
            primary_key: "usLastCharIndex".to_string(),
            message: format!(
                "usLastCharIndex = {}，但 cmap 里存在更高的 BMP 码位 {}",
                hex4_fmt(last),
                u_fmt(hi)
            ),
            evidence: vec![
                ("field".to_string(), JsonValue::str("usLastCharIndex")),
                ("declared".to_string(), JsonValue::str(hex4_fmt(last))),
                ("measured_max".to_string(), JsonValue::str(u_fmt(hi))),
            ],
            spec_ref: METADATA_SPEC_REF.to_string(),
        });
    }
    if first != 0xFFFF && last != 0xFFFF && first > last {
        out.push(Finding {
            module: "metadata",
            code: CODE_CHAR_INDEX.to_string(),
            severity: "warn",
            primary_key: "usFirstCharIndex".to_string(),
            message: format!(
                "usFirstCharIndex = {} 大于 usLastCharIndex = {}（区间为空）",
                hex4_fmt(first),
                hex4_fmt(last)
            ),
            evidence: vec![
                ("field".to_string(), JsonValue::str("usFirstCharIndex")),
                ("declared".to_string(), JsonValue::str(hex4_fmt(first))),
                (
                    "usLastCharIndex".to_string(),
                    JsonValue::str(hex4_fmt(last)),
                ),
            ],
            spec_ref: METADATA_SPEC_REF.to_string(),
        });
    }
    Ok(out)
}

/// §六.9.1 分类。JSON 对象的键永远是字符串，而 legacy 用整数 nameID 取值
/// （`subset_ids.get(4)`），所以两侧字典的查找结果永远是 None。
fn name_lookup(_ids: &JsonValue, _nid: i64) -> bool {
    false
}

/// metadata 模式：`api._metadata` 的编排。
pub fn metadata_mode(subject: &JsonValue) -> Result<Outcome, OrganError> {
    let os2 = subject.get("os2").cloned().unwrap_or(JsonValue::Null);
    if !os2.truthy() {
        return Ok(Outcome {
            findings: Vec::new(),
            skips: vec![Skip {
                module: "metadata",
                reason: REASON_NO_OS2.to_string(),
                detail: "subset: 该字体没有 OS/2 表".to_string(),
            }],
            summary: empty_summary(),
        });
    }
    let codepoints = py_set(subject.get("codepoints"));
    let unicode_ranges: Vec<JsonValue> = match subject.get("unicode_ranges") {
        Some(v) if v.truthy() => v
            .as_array()
            .map(|a| a.to_vec())
            .unwrap_or_else(|| vec![v.clone()]),
        _ => Vec::new(),
    };
    let subset_ids = match subject.get("subset_name_ids") {
        Some(v) if v.truthy() => v.clone(),
        _ => JsonValue::Object(Vec::new()),
    };
    let source_ids: Option<&JsonValue> = subject.get("source_name_ids").filter(|v| !v.is_null());

    // _name_state
    let mut present: Vec<i64> = Vec::new();
    let mut default_stripped: Vec<i64> = Vec::new();
    let mut author_absent: Vec<i64> = Vec::new();
    let mut unclassified: Vec<i64> = Vec::new();
    for nid in REQUIRED_NAME_IDS {
        if name_lookup(&subset_ids, nid) {
            present.push(nid);
            continue;
        }
        match source_ids {
            None => unclassified.push(nid),
            Some(src) => {
                if name_lookup(src, nid) {
                    default_stripped.push(nid);
                } else {
                    author_absent.push(nid);
                }
            }
        }
    }

    let mut findings: Vec<Finding> = Vec::new();
    let mut skips: Vec<Skip> = Vec::new();

    // _name_findings：只有「默认剥离」产 finding
    for nid in &default_stripped {
        let (code, spec_ref) = NAME_CODES
            .iter()
            .find(|(id, _, _)| id == nid)
            .map(|(_, c, s)| (*c, *s))
            .unwrap_or(("NAME_STRIPPED", "data/README §6.9.1"));
        findings.push(Finding {
            module: "metadata",
            code: code.to_string(),
            severity: "warn",
            primary_key: format!("nameID{}", nid),
            message: format!(
                "原字体有 nameID {}，产物里没有（默认 name_IDs 白名单把它剥掉了）",
                nid
            ),
            evidence: vec![
                ("nameID".to_string(), JsonValue::Int(*nid)),
                ("source_present".to_string(), JsonValue::Bool(true)),
                ("subset_present".to_string(), JsonValue::Bool(false)),
                (
                    "classification".to_string(),
                    JsonValue::str(CLASS_DEFAULT_STRIPPED),
                ),
            ],
            spec_ref: spec_ref.to_string(),
        });
    }

    findings.extend(codepage_findings(&os2, &codepoints));
    let (ur, _unknown) = unicode_range_findings(&os2, &codepoints, &unicode_ranges);
    findings.extend(ur);
    let measured_arg: Option<&JsonValue> = subject.get("measured_glyphs").filter(|v| !v.is_null());
    let (maxp_f, measured) = maxp_findings(os2.get("numGlyphs"), measured_arg)?;
    findings.extend(maxp_f);
    if measured.is_none() {
        skips.push(Skip {
            module: "metadata",
            reason: REASON_NO_OUTLINE.to_string(),
            detail: "subset: 既无 glyf/loca 也无 CFF，maxp 无独立量可比（其余判定照常）"
                .to_string(),
        });
    }
    findings.extend(char_index_findings(&os2, &codepoints)?);

    let mut classes: Vec<(String, JsonValue)> = Vec::new();
    for (name, list) in [
        (CLASS_DEFAULT_STRIPPED, &default_stripped),
        (CLASS_AUTHOR_ABSENT, &author_absent),
        (CLASS_UNCLASSIFIED, &unclassified),
    ] {
        if !list.is_empty() {
            classes.push((name.to_string(), int_array(list)));
        }
    }

    let summary = JsonValue::obj(vec![(
        "metadata",
        JsonValue::obj(vec![
            (
                "name",
                JsonValue::obj(vec![
                    ("present", int_array(&present)),
                    ("classes", JsonValue::Object(classes)),
                ]),
            ),
            (
                "unicode_ranges",
                unicode_range_summary(&os2, &codepoints, &unicode_ranges),
            ),
            (
                "maxp",
                JsonValue::obj(vec![
                    (
                        "numGlyphs",
                        os2.get("numGlyphs").cloned().unwrap_or(JsonValue::Null),
                    ),
                    ("measured", measured.unwrap_or(JsonValue::Null)),
                ]),
            ),
            ("codepoints_total", JsonValue::Int(codepoints.len() as i64)),
        ]),
    )]);
    Ok(Outcome {
        findings,
        skips,
        summary,
    })
}
