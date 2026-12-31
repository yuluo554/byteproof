//! 规范 JSON、digest 与 finding ID（移植自 `merge_fidelity/canonical.py`）。
//!
//! 不变量：`dumps` 幂等；`digest_of` 对键插入顺序不敏感、对值敏感；
//! `finding_id` 内容寻址（sha1，`\\x1f` 分隔符）。

use organ_core::exit::OrganError;
use organ_core::json::{format_float_python, write_py_string, JsonValue};
use sha2::{Digest, Sha256};

pub const DIGEST_FIELD: &str = "digest";
pub const ID_SEPARATOR: char = '\u{1f}';

/// `json.dumps(obj, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\\n"`.
pub fn dumps(value: &JsonValue) -> String {
    let mut out = String::new();
    write_sorted(&mut out, value);
    out.push('\n');
    out
}

fn write_sorted(out: &mut String, value: &JsonValue) {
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
                write_sorted(out, item);
            }
            out.push(']');
        }
        JsonValue::Object(pairs) => {
            let mut sorted: Vec<&(String, JsonValue)> = pairs.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_py_string(out, k);
                out.push(':');
                write_sorted(out, v);
            }
            out.push('}');
        }
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut hex = String::with_capacity(out.len() * 2);
    for byte in out.iter() {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}

/// `hashlib.sha1(data).hexdigest()`.
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg: Vec<u8> = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut hex = String::with_capacity(40);
    for word in h.iter() {
        hex.push_str(&format!("{:08x}", word));
    }
    hex
}

/// 报告 digest = sha256(规范 JSON 去掉 `digest` 字段自身后的字节)。
pub fn digest_of(report: &JsonValue) -> Result<String, OrganError> {
    let pairs = match report.as_object() {
        Some(pairs) => pairs,
        None => {
            return Err(OrganError::input(
                "TypeError",
                "digest_of 只接受 dict（规范报告对象）",
            ))
        }
    };
    let body: Vec<(String, JsonValue)> = pairs
        .iter()
        .filter(|(k, _)| k != DIGEST_FIELD)
        .cloned()
        .collect();
    let text = dumps(&JsonValue::Object(body));
    Ok(sha256_hex(text.as_bytes()))
}

/// 内容寻址 finding ID = sha1(merge_oid ‖ path ‖ old_range ‖ new_range ‖ kind)。
pub fn finding_id(parts: &[&str]) -> Result<String, OrganError> {
    for part in parts {
        if part.contains(ID_SEPARATOR) {
            return Err(OrganError::value_error("组成部分不得包含分隔符 U+001F"));
        }
    }
    let joined = parts.join(&ID_SEPARATOR.to_string());
    Ok(sha1_hex(joined.as_bytes()))
}

/// hunk 区间字符串 `<start>,<count>`（0 基）；`count <= 0` 或该侧不存在 → `-`。
pub fn range_str(start: i64, count: i64, side_present: bool) -> String {
    if !side_present || count <= 0 {
        return "-".to_string();
    }
    format!("{},{}", start, count)
}
