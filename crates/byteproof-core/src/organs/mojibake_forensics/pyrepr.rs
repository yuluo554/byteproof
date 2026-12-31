//! Python `repr(str)` / `repr(value)` for the ledger messages.
//!
//! `organ_core::json::py_repr_str` only escapes Rust's `char::is_control()`
//! (category Cc); CPython's `repr` also escapes every non-printable code point
//! (Cf, Co, Cs, Cn, Zl, Zp, Zs except space).  The non-printable ranges below
//! were dumped from the legacy Python oracle (`chr(cp).isprintable()`), so
//! `%r` in messages matches byte for byte.

use organ_core::json::JsonValue;

static PRINTABLE: &[u8] = include_bytes!("printable.bin");

fn u32_at(idx: usize) -> u32 {
    let o = idx * 4;
    let b = &PRINTABLE[o..o + 4];
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// `chr(cp).isprintable()` in CPython.
pub fn is_printable(cp: u32) -> bool {
    let count = u32_at(0) as usize;
    let (mut lo, mut hi) = (0usize, count);
    // first range whose end >= cp
    while lo < hi {
        let mid = (lo + hi) / 2;
        if u32_at(1 + 2 * mid + 1) < cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == count {
        return true;
    }
    let start = u32_at(1 + 2 * lo);
    cp < start
}

/// Python `repr(str)`.
pub fn py_repr_str(s: &str) -> String {
    let has_single = s.contains('\'');
    let has_double = s.contains('"');
    let quote = if has_single && !has_double { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        let cp = c as u32;
        if c == quote || c == '\\' {
            out.push('\\');
            out.push(c);
        } else if c == '\t' {
            out.push_str("\\t");
        } else if c == '\n' {
            out.push_str("\\n");
        } else if c == '\r' {
            out.push_str("\\r");
        } else if cp < 0x20 || cp == 0x7F {
            out.push_str(&format!("\\x{:02x}", cp));
        } else if cp < 0x100 {
            if is_printable(cp) {
                out.push(c);
            } else {
                out.push_str(&format!("\\x{:02x}", cp));
            }
        } else if cp < 0x10000 {
            if is_printable(cp) {
                out.push(c);
            } else {
                out.push_str(&format!("\\u{:04x}", cp));
            }
        } else if is_printable(cp) {
            out.push(c);
        } else {
            out.push_str(&format!("\\U{:08x}", cp));
        }
    }
    out.push(quote);
    out
}

/// Python `repr(value)` for the JSON values the organ echoes.
pub fn py_repr_value(v: &JsonValue) -> String {
    match v {
        JsonValue::Str(s) => py_repr_str(s),
        JsonValue::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&py_repr_value(item));
            }
            out.push(']');
            out
        }
        JsonValue::Object(pairs) => {
            let mut out = String::from("{");
            for (i, (k, val)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&py_repr_str(k));
                out.push_str(": ");
                out.push_str(&py_repr_value(val));
            }
            out.push('}');
            out
        }
        other => other.py_repr(),
    }
}
