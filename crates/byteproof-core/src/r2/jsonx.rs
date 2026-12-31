//! Shared helpers for the R2 port: Python-shaped JSON output (sorted keys),
//! Python equality and exact integer handling.
//!
//! `store.serialize` / `contract.canonical_json` both use
//! `json.dumps(..., ensure_ascii=False, sort_keys=True)`; the organ-core writer
//! keeps insertion order, so the sorted writer lives here.

use organ_core::json::{format_float_python, write_py_string, JsonValue};
use std::cmp::Ordering;

fn indent(out: &mut String, n: usize) {
    for _ in 0..n {
        out.push(' ');
    }
}

fn sorted_pairs(pairs: &[(String, JsonValue)]) -> Vec<&(String, JsonValue)> {
    let mut rows: Vec<&(String, JsonValue)> = pairs.iter().collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

/// `json.dumps(value, ensure_ascii=False, indent=2, sort_keys=True)` (no newline).
pub fn write_python_sorted(out: &mut String, value: &JsonValue, level: usize) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Int(i) => out.push_str(&i.to_string()),
        JsonValue::BigInt(s) => out.push_str(s),
        JsonValue::Float(f) => out.push_str(&format_float_python(*f)),
        JsonValue::Str(s) => write_py_string(out, s),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            let child = level + 1;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                indent(out, child * 2);
                write_python_sorted(out, item, child);
            }
            out.push('\n');
            indent(out, level * 2);
            out.push(']');
        }
        JsonValue::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            let child = level + 1;
            for (i, (k, v)) in sorted_pairs(pairs).iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                indent(out, child * 2);
                write_py_string(out, k);
                out.push_str(": ");
                write_python_sorted(out, v, child);
            }
            out.push('\n');
            indent(out, level * 2);
            out.push('}');
        }
    }
}

/// `store.serialize(payload)`: sorted pretty JSON + trailing newline.
pub fn serialize(payload: &JsonValue) -> String {
    let mut out = String::new();
    write_python_sorted(&mut out, payload, 0);
    out.push('\n');
    out
}

fn write_compact_sorted(out: &mut String, value: &JsonValue) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Int(i) => out.push_str(&i.to_string()),
        JsonValue::BigInt(s) => out.push_str(s),
        JsonValue::Float(f) => out.push_str(&format_float_python(*f)),
        JsonValue::Str(s) => write_py_string(out, s),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact_sorted(out, item);
            }
            out.push(']');
        }
        JsonValue::Object(pairs) => {
            out.push('{');
            for (i, (k, v)) in sorted_pairs(pairs).iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_py_string(out, k);
                out.push(':');
                write_compact_sorted(out, v);
            }
            out.push('}');
        }
    }
}

/// `contract.canonical_json`: `sort_keys=True, separators=(",", ":")`.
pub fn canonical_json(value: &JsonValue) -> String {
    let mut out = String::new();
    write_compact_sorted(&mut out, value);
    out
}

/// Python equality (`==`) between parsed JSON values: numbers compare across
/// int/float/bool, dicts compare order-insensitively.
pub fn py_eq(a: &JsonValue, b: &JsonValue) -> bool {
    use JsonValue::*;
    match (a, b) {
        (Null, Null) => true,
        (Str(x), Str(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (Int(x), Int(y)) => x == y,
        (BigInt(x), BigInt(y)) => x == y,
        (BigInt(x), Int(y)) | (Int(y), BigInt(x)) => *x == y.to_string(),
        (Bool(x), Int(y)) | (Int(y), Bool(x)) => (*x as i64) == *y,
        (Float(x), Float(y)) => x == y,
        (Float(x), Int(y)) | (Int(y), Float(x)) => *x == (*y as f64),
        (Float(x), Bool(y)) | (Bool(y), Float(x)) => *x == if *y { 1.0 } else { 0.0 },
        (Array(x), Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| py_eq(p, q))
        }
        (Object(x), Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.iter()
                        .find(|(ky, _)| ky == k)
                        .map(|(_, vy)| py_eq(v, vy))
                        .unwrap_or(false)
                })
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Exact integers (Python int is unbounded; json.rs keeps oversized ints as text)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntVal {
    pub neg: bool,
    pub mag: String,
}

impl IntVal {
    pub fn from_i64(v: i64) -> IntVal {
        let neg = v < 0;
        let mag = if v == 0 {
            "0".to_string()
        } else {
            v.unsigned_abs().to_string()
        };
        IntVal {
            neg: neg && mag != "0",
            mag,
        }
    }
    pub fn from_decimal(text: &str) -> Option<IntVal> {
        let (neg, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let trimmed = digits.trim_start_matches('0');
        let mag = if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        };
        Some(IntVal {
            neg: neg && mag != "0",
            mag,
        })
    }
    pub fn to_py_string(&self) -> String {
        if self.neg {
            format!("-{}", self.mag)
        } else {
            self.mag.clone()
        }
    }
    pub fn to_i64(&self) -> Option<i64> {
        let mag: i64 = self.mag.parse().ok()?;
        Some(if self.neg { -mag } else { mag })
    }
    pub fn cmp_val(&self, other: &IntVal) -> Ordering {
        let rank = |v: &IntVal| -> i8 {
            if v.mag == "0" {
                0
            } else if v.neg {
                -1
            } else {
                1
            }
        };
        let (ra, rb) = (rank(self), rank(other));
        if ra != rb {
            return ra.cmp(&rb);
        }
        if ra == 0 {
            return Ordering::Equal;
        }
        let mag_ord = self
            .mag
            .len()
            .cmp(&other.mag.len())
            .then_with(|| self.mag.cmp(&other.mag));
        if ra < 0 {
            mag_ord.reverse()
        } else {
            mag_ord
        }
    }
}

/// Python `isinstance(value, int) and not isinstance(value, bool)`.
pub fn as_pyint(v: &JsonValue) -> Option<IntVal> {
    match v {
        JsonValue::Int(i) => Some(IntVal::from_i64(*i)),
        JsonValue::BigInt(s) => IntVal::from_decimal(s),
        _ => None,
    }
}
