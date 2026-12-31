//! Shared primitives of the `subset-audit` organ: Python-compatible
//! `int()` / `strip()` / `%04X`, finding & skip shapes, canonical ordering.
//!
//! 1:1 port of `subset_audit/core.py` (canonical face) and `spec.py`.

use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, JsonValue};

pub const MODES: [&str; 3] = ["coverage-diff", "layout-survival", "metadata"];
pub const DEFAULT_MODE: &str = "coverage-diff";
pub const SEVERITIES: [&str; 3] = ["error", "warn", "note"];
pub const NOTDEF_NAMES: [&str; 3] = [".notdef", "glyph00000", ""];
pub const BMP_MAX: i64 = 0xFFFF;
pub const EXTA_LO: i64 = 0x3400;
pub const EXTA_HI: i64 = 0x4DBF;
pub const EXTB_LO: i64 = 0x20000;
pub const EXTB_HI: i64 = 0x2FA1F;

pub const COVERAGE_SPEC_REF: &str = "data/README §6.2";
pub const CODE_MISSING: &str = "MISSING_IN_SOURCE";
pub const CODE_LOST: &str = "LOST_IN_SUBSET";
pub const CATEGORIES: [&str; 3] = ["OK", "MISSING_IN_SOURCE", "LOST_IN_SUBSET"];
pub const BLOCKS: [&str; 4] = ["BMP", "ExtA", "ExtB+", "other"];
pub const REASON_NO_CMAP_TABLE: &str = "no_cmap_table";
#[allow(dead_code)]
pub const REASON_NO_UNICODE_CMAP: &str = "no_unicode_cmap";
pub const CODE_FEATURE_LOST: &str = "LAYOUT_FEATURE_LOST";
pub const CODE_LIGATURE_LOST: &str = "LAYOUT_LIGATURE_LOST";
pub const CODE_LIGATURE_RENAMED: &str = "LAYOUT_LIGATURE_RENAMED";
pub const REASON_NO_TABLES: &str = "no_layout_tables";
pub const REASON_ONE_SIDE: &str = "layout_tables_missing_on_one_side";
pub const LIGATURE_SCOPE_ALL: &str = "all";
pub const LAYOUT_TAGS: [&str; 2] = ["GSUB", "GPOS"];
pub const METADATA_SPEC_REF: &str = "data/README §6.9";
pub const REASON_NO_OS2: &str = "no_os2_table";
pub const REASON_NO_OUTLINE: &str = "no_outline_table";
pub const LATIN1_HI: i64 = 0x00FF;
pub const REQUIRED_NAME_IDS: [i64; 9] = [0, 1, 2, 3, 4, 6, 13, 14, 17];
pub const CLASS_DEFAULT_STRIPPED: &str = "default_stripped";
pub const CLASS_AUTHOR_ABSENT: &str = "author_absent";
pub const CLASS_UNCLASSIFIED: &str = "unclassified";
pub const CODE_CODEPAGE_LATIN1: &str = "CODEPAGE_CLAIMS_LATIN1_WITHOUT_COVERAGE";
pub const CODEPAGE_LATIN1_SPEC_REF: &str = "data/README §6.9.2";
pub const CODE_UNICODE_OVER: &str = "UNICODE_RANGE_OVER_DECLARED";
pub const CODE_MAXP_MISMATCH: &str = "MAXP_NUM_GLYPHS_MISMATCH";
pub const CODE_CHAR_INDEX: &str = "CHAR_INDEX_MISMATCH";
pub const LAYOUT_SPEC_REF: &str = "data/README §6.5";

/// `(code, spec_ref)` per required nameID (§六.9.1 白名单).
pub const NAME_CODES: [(i64, &str, &str); 9] = [
    (0, "NAME_COPYRIGHT_STRIPPED", "data/README §6.9.1"),
    (1, "NAME_FAMILY_STRIPPED", "data/README §6.9.1"),
    (2, "NAME_SUBFAMILY_STRIPPED", "data/README §6.9.1"),
    (3, "NAME_UNIQUE_ID_STRIPPED", "data/README §6.9.1"),
    (4, "NAME_FULL_NAME_STRIPPED", "data/README §6.9.1"),
    (6, "NAME_POSTSCRIPT_STRIPPED", "data/README §6.9.1"),
    (13, "NAME_LICENSE_STRIPPED", "data/README §6.9.1"),
    (14, "NAME_LICENSE_URL_STRIPPED", "data/README §6.9.1"),
    (17, "NAME_TYPOGRAPHIC_STRIPPED", "data/README §6.9.1"),
];

/// One finding dict (keys in the legacy order).
#[derive(Debug, Clone)]
pub struct Finding {
    pub module: &'static str,
    pub code: String,
    pub severity: &'static str,
    pub primary_key: String,
    pub message: String,
    pub evidence: Vec<(String, JsonValue)>,
    pub spec_ref: String,
}

/// One `skipped(...)` dict.
#[derive(Debug, Clone)]
pub struct Skip {
    pub module: &'static str,
    pub reason: String,
    pub detail: String,
}

/// `(findings, skips, summary)` of one判定模块.
pub struct Outcome {
    pub findings: Vec<Finding>,
    pub skips: Vec<Skip>,
    pub summary: JsonValue,
}

pub fn empty_summary() -> JsonValue {
    JsonValue::Object(Vec::new())
}

/// `U+5B57` (uppercase, at least four digits).
pub fn u_fmt(cp: i64) -> String {
    format!("U+{}", u_fmt_hex4(cp))
}

/// `"0x%04X" % cp`.
pub fn hex4_fmt(cp: i64) -> String {
    format!("0x{}", u_fmt_hex4(cp))
}

fn u_fmt_hex4(cp: i64) -> String {
    if cp < 0 {
        let digits = format!("{:X}", (cp as i128).unsigned_abs());
        let pad = 3usize.saturating_sub(digits.len());
        format!("-{}{}", "0".repeat(pad), digits)
    } else {
        format!("{:04X}", cp as u64)
    }
}

/// `(module, severity rank, primary_key)` ordering (legacy `sort_findings`).
pub fn sort_findings(items: &mut [Finding]) {
    items.sort_by(|a, b| {
        a.module
            .cmp(b.module)
            .then_with(|| severity_rank(a.severity).cmp(&severity_rank(b.severity)))
            .then_with(|| a.primary_key.cmp(&b.primary_key))
    });
}

fn severity_rank(severity: &str) -> i64 {
    match SEVERITIES.iter().position(|s| *s == severity) {
        Some(i) => i as i64,
        None => 99,
    }
}

// ---------------------------------------------------------------- Python bits
/// Python `str.isspace()` for the strip face (adds \x1c-\x1f to Unicode WS).
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// Python `str.strip()`.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// `int(s, base)` for a Python string literal; errors keep the CPython text.
pub fn parse_int_str(s: &str, base: u32) -> Result<i64, OrganError> {
    let fail = || {
        OrganError::value_error(format!(
            "invalid literal for int() with base {}: {}",
            base,
            py_repr_str(s)
        ))
    };
    let t = py_strip(s);
    if t.is_empty() {
        return Err(fail());
    }
    let bytes: Vec<char> = t.chars().collect();
    let mut i = 0usize;
    let mut neg = false;
    if bytes[i] == '+' || bytes[i] == '-' {
        neg = bytes[i] == '-';
        i += 1;
    }
    if base == 16
        && i + 1 < bytes.len()
        && bytes[i] == '0'
        && (bytes[i + 1] == 'x' || bytes[i + 1] == 'X')
    {
        i += 2;
    }
    let mut acc: i64 = 0;
    let mut digits = 0usize;
    let mut prev_underscore = false;
    while i < bytes.len() {
        let c = bytes[i];
        if c == '_' {
            if digits == 0 || prev_underscore {
                return Err(fail());
            }
            prev_underscore = true;
            i += 1;
            continue;
        }
        let d = match c.to_digit(base) {
            Some(d) => d as i64,
            None => return Err(fail()),
        };
        acc = acc.wrapping_mul(base as i64).wrapping_add(d);
        digits += 1;
        prev_underscore = false;
        i += 1;
    }
    if digits == 0 || prev_underscore {
        return Err(fail());
    }
    Ok(if neg { -acc } else { acc })
}

/// Python `int(value)`.
pub fn py_int(value: &JsonValue) -> Result<i64, OrganError> {
    match value {
        JsonValue::Int(i) => Ok(*i),
        JsonValue::Bool(b) => Ok(if *b { 1 } else { 0 }),
        JsonValue::Float(f) => Ok(*f as i64),
        JsonValue::BigInt(s) => s
            .parse::<i64>()
            .or_else(|_| s.parse::<f64>().map(|f| f as i64))
            .map_err(|_| OrganError::value_error(format!("cannot convert {} to int", s))),
        JsonValue::Str(s) => parse_int_str(s, 10),
        other => Err(OrganError::input(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                other.type_name()
            ),
        )),
    }
}

/// Numeric view used for Python numeric comparisons and set membership
/// (`bool` counts as 0/1, like `isinstance(True, int)`).
pub fn num_of(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Int(i) => Some(*i as f64),
        JsonValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        JsonValue::Float(f) => Some(*f),
        JsonValue::BigInt(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

/// Python `==` for JSON scalars (numeric cross-type equality included).
pub fn py_eq(a: &JsonValue, b: &JsonValue) -> bool {
    match (num_of(a), num_of(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// `set(value)` for the shapes JSON subjects produce: list items, string
/// characters, dict keys (Python set-of-unhashables raises, not reachable).
pub fn set_items(value: Option<&JsonValue>) -> Vec<JsonValue> {
    match value {
        None => Vec::new(),
        Some(v) if !v.truthy() => Vec::new(),
        Some(JsonValue::Array(items)) => items.clone(),
        Some(JsonValue::Str(s)) => s.chars().map(|c| JsonValue::Str(c.to_string())).collect(),
        Some(JsonValue::Object(pairs)) => pairs
            .iter()
            .map(|(k, _)| JsonValue::Str(k.clone()))
            .collect(),
        Some(other) => vec![other.clone()],
    }
}

/// `set(...)` de-duplicated by Python equality, order preserved.
pub fn py_set(value: Option<&JsonValue>) -> Vec<JsonValue> {
    let mut out: Vec<JsonValue> = Vec::new();
    for item in set_items(value) {
        if !out.iter().any(|seen| py_eq(seen, &item)) {
            out.push(item);
        }
    }
    out
}

pub fn block_of(cp: i64) -> &'static str {
    if (EXTA_LO..=EXTA_HI).contains(&cp) {
        return "ExtA";
    }
    if (EXTB_LO..=EXTB_HI).contains(&cp) {
        return "ExtB+";
    }
    if (0..=BMP_MAX).contains(&cp) {
        return "BMP";
    }
    "other"
}

pub fn block_counts(cps: &[i64]) -> JsonValue {
    let mut counts: Vec<(String, JsonValue)> = BLOCKS
        .iter()
        .map(|b| (b.to_string(), JsonValue::Int(0)))
        .collect();
    let mut unique: Vec<i64> = cps.to_vec();
    unique.sort_unstable();
    unique.dedup();
    for cp in unique {
        let block = block_of(cp);
        if let Some(slot) = counts.iter_mut().find(|(k, _)| k == block) {
            if let JsonValue::Int(n) = slot.1 {
                slot.1 = JsonValue::Int(n + 1);
            }
        }
    }
    JsonValue::Object(counts)
}

// ---------------------------------------------------------------- closure
fn lookup(table: &[(u32, &[u32])], cp: u32) -> Option<Vec<i64>> {
    table
        .binary_search_by(|(k, _)| k.cmp(&cp))
        .ok()
        .map(|idx| table[idx].1.iter().map(|c| *c as i64).collect())
}

const HANGUL_SBASE: i64 = 0xAC00;
const HANGUL_SCOUNT: i64 = 11172;

fn hangul_decompose(cp: i64) -> Vec<i64> {
    let s = cp - HANGUL_SBASE;
    let l = 0x1100 + s / 588;
    let v = 0x1161 + (s % 588) / 28;
    let t = s % 28;
    if t > 0 {
        vec![l, v, 0x11A7 + t]
    } else {
        vec![l, v]
    }
}

fn normalize(form: &str, cp: i64) -> Vec<i64> {
    let u = cp as u32;
    if form == "NFD" {
        if (HANGUL_SBASE..HANGUL_SBASE + HANGUL_SCOUNT).contains(&cp) {
            return hangul_decompose(cp);
        }
        lookup(super::unicode_tables::NFD, u).unwrap_or_else(|| vec![cp])
    } else {
        lookup(super::unicode_tables::NFC, u).unwrap_or_else(|| vec![cp])
    }
}

/// 组合字符闭包：NFD 分解与 NFC 合成（§六.2.1）。
pub fn closure(cps: &[i64]) -> Result<(Vec<i64>, Vec<i64>), OrganError> {
    let mut base: Vec<i64> = cps.to_vec();
    base.sort_unstable();
    base.dedup();
    let mut closed: Vec<i64> = base.clone();
    for &cp in &base {
        if !(0..=0x10FFFF).contains(&cp) {
            return Err(OrganError::value_error("chr() arg not in range(0x110000)"));
        }
        for form in ["NFD", "NFC"] {
            for out in normalize(form, cp) {
                if !closed.contains(&out) {
                    closed.push(out);
                }
            }
        }
    }
    let mut closed_sorted = closed.clone();
    closed_sorted.sort_unstable();
    let added: Vec<i64> = closed_sorted
        .iter()
        .cloned()
        .filter(|cp| !base.contains(cp))
        .collect();
    Ok((closed_sorted, added))
}
