//! config-drift real adapter (port of `byteproof/pack/config_pair.py`):
//! single-artifact config pair `config/old.json` / `config/new.json`.

use super::contract::{breach, input};
use super::reader::{sha256_hex, Reading, ReadingEntry};
use super::zip::ZipArchive;
use organ_core::exit::OrganError;
use organ_core::json::{self, py_repr_str, py_str, JsonValue};
use std::cmp::Ordering;

use crate::organs::config_drift::value as cfg_value;

pub const ADAPTER_ID: &str = "config-drift.json-pair/1";
pub const OLD_MEMBER: &str = "config/old.json";
pub const NEW_MEMBER: &str = "config/new.json";
pub const MEMBERS: [&str; 2] = [OLD_MEMBER, NEW_MEMBER];

const QUANTITY_MARKERS: [&str; 3] = ["/resources/", "/capacity", "/allocatable"];
const QUANTITY_SEGMENTS: [&str; 5] = [
    "memory",
    "cpu",
    "storage",
    "ephemeral-storage",
    "hugepages-",
];
const DURATION_SEGMENTS: [&str; 10] = [
    "duration", "timeout", "ttl", "interval", "delay", "period", "grace", "deadline", "cooldown",
    "backoff",
];

const EMPTY_OBJECT: &str = "{}";
const EMPTY_ARRAY: &str = "[]";
const NON_FINITE_REASON: &str = "non_finite_number";

/// The config pair member is not in the artifact (or is not a regular file).
pub enum PairError {
    MemberMissing(String),
    Organ(OrganError),
}

impl From<OrganError> for PairError {
    fn from(err: OrganError) -> PairError {
        PairError::Organ(err)
    }
}

// ------------------------------------------------------------- 1. read bytes
fn zip_member_bytes(
    archive_path: &str,
    member: &str,
    max_bytes: i64,
) -> Result<Option<Vec<u8>>, OrganError> {
    let archive = match ZipArchive::open(archive_path) {
        Ok(a) => a,
        Err(err) => {
            return Err(input(format!(
                "读取 {} 失败：{}: {}",
                member, err.name, err.message
            )))
        }
    };
    let index = match archive.entries.iter().rposition(|e| e.name == member) {
        Some(i) => i,
        None => return Ok(None),
    };
    let info = &archive.entries[index];
    if info.name.ends_with('/') {
        return Ok(None);
    }
    if info.file_size as i64 > max_bytes {
        return Err(input(format!(
            "{} 声明字节数 {} 超过 max_entry_bytes={}",
            member, info.file_size, max_bytes
        )));
    }
    let data = match archive.read_member(index) {
        Ok(d) => d,
        Err(err) => {
            return Err(input(format!(
                "读取 {} 失败：{}: {}",
                member, err.name, err.message
            )))
        }
    };
    if data.len() as i64 > max_bytes {
        return Err(input(format!(
            "{} 实际字节数超过 max_entry_bytes={}",
            member, max_bytes
        )));
    }
    Ok(Some(data))
}

/// Lexer pass: reject non-standard constants (NaN/Infinity) and duplicate keys
/// the way `parse_constant=_reject_constant` / `object_pairs_hook` would.
fn screen_constants_and_duplicates(text: &str) -> Result<(), OrganError> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    // stack of object key sets; None marks an array frame
    let mut stack: Vec<Option<Vec<String>>> = Vec::new();
    let mut expect_key: Vec<bool> = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            // scan a JSON string
            let mut out = String::new();
            let mut j = i + 1;
            let mut closed = false;
            while j < chars.len() {
                let ch = chars[j];
                if ch == '\\' {
                    match chars.get(j + 1) {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('/') => out.push('/'),
                        Some('b') => out.push('\u{08}'),
                        Some('f') => out.push('\u{0c}'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some('u') => {
                            let mut cp = 0u32;
                            for k in 0..4 {
                                if let Some(d) = chars.get(j + 2 + k).and_then(|x| x.to_digit(16)) {
                                    cp = (cp << 4) | d;
                                } else {
                                    return Ok(());
                                }
                            }
                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                            j += 4;
                        }
                        _ => return Ok(()),
                    }
                    j += 2;
                    continue;
                }
                if ch == '"' {
                    closed = true;
                    break;
                }
                out.push(ch);
                j += 1;
            }
            if !closed {
                return Ok(());
            }
            if let Some(Some(keys)) = stack.last_mut() {
                if expect_key.last().copied().unwrap_or(false) {
                    if keys.iter().any(|k| k == &out) {
                        return Err(input(format!("JSON 对象含重复键：{}", py_repr_str(&out))));
                    }
                    keys.push(out.clone());
                    if let Some(slot) = expect_key.last_mut() {
                        *slot = false;
                    }
                }
            }
            i = j + 1;
            continue;
        }
        if c == '{' {
            stack.push(Some(Vec::new()));
            expect_key.push(true);
            i += 1;
            continue;
        }
        if c == '[' {
            stack.push(None);
            expect_key.push(false);
            i += 1;
            continue;
        }
        if c == '}' || c == ']' {
            stack.pop();
            expect_key.pop();
            i += 1;
            continue;
        }
        if c == ',' {
            if let Some(Some(_)) = stack.last() {
                if let Some(slot) = expect_key.last_mut() {
                    *slot = true;
                }
            }
            i += 1;
            continue;
        }
        if c == 'N' && chars[i..].starts_with(&['N', 'a', 'N']) {
            return Err(input("JSON 含非标准常量 NaN（NaN/Infinity 不是合法 JSON）"));
        }
        if c == 'I' && chars[i..].starts_with(&['I', 'n', 'f', 'i', 'n', 'i', 't', 'y']) {
            return Err(input(
                "JSON 含非标准常量 Infinity（NaN/Infinity 不是合法 JSON）",
            ));
        }
        if c == '-' && chars[i..].starts_with(&['-', 'I', 'n', 'f', 'i', 'n', 'i', 't', 'y']) {
            return Err(input(
                "JSON 含非标准常量 -Infinity（NaN/Infinity 不是合法 JSON）",
            ));
        }
        if c == 'u' && chars[i..].starts_with(&['u', 'n', 'd', 'e', 'f', 'i', 'n', 'e', 'd']) {
            return Err(input(
                "JSON 含非标准常量 undefined（NaN/Infinity 不是合法 JSON）",
            ));
        }
        i += 1;
    }
    Ok(())
}

fn decode_json(member: &str, raw: &[u8]) -> Result<JsonValue, OrganError> {
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t.to_string(),
        Err(_) => {
            let err = organ_core::io::decode_utf8(raw)
                .err()
                .map(|e| e.message)
                .unwrap_or_default();
            return Err(input(format!("{} 不是 UTF-8 文本：{}", member, err)));
        }
    };
    screen_constants_and_duplicates(&text)?;
    let document = match json::parse(&text) {
        Ok(v) => v,
        Err(e) => return Err(input(format!("{} 不是合法 JSON：{}", member, e))),
    };
    if document.as_object().is_none() {
        let type_name = match &document {
            JsonValue::Null => "NoneType",
            JsonValue::Bool(_) => "bool",
            JsonValue::Int(_) | JsonValue::BigInt(_) => "int",
            JsonValue::Float(_) => "float",
            JsonValue::Str(_) => "str",
            JsonValue::Array(_) => "list",
            JsonValue::Object(_) => "dict",
        };
        return Err(input(format!(
            "{} 顶层必须是 JSON 对象（实际 {}）",
            member, type_name
        )));
    }
    Ok(document)
}

pub fn load_pair(artifact: &str, reading: &Reading) -> Result<(JsonValue, JsonValue), PairError> {
    let max_bytes = reading.limits.get_i64("max_entry_bytes");
    let max_bytes = if max_bytes == 0 {
        64 * 1024 * 1024
    } else {
        max_bytes
    };
    let mut documents: Vec<JsonValue> = Vec::new();
    for member in MEMBERS {
        let entry: Option<&ReadingEntry> = reading.entries.iter().find(|e| e.path == member);
        let entry = match entry {
            Some(e) if e.kind == "file" => e,
            _ => return Err(PairError::MemberMissing(member.to_string())),
        };
        let raw = match zip_member_bytes(artifact, member, max_bytes)? {
            Some(bytes) => bytes,
            None => return Err(PairError::MemberMissing(member.to_string())),
        };
        if raw.len() as u64 != entry.size_bytes || sha256_hex(&raw) != entry.sha256 {
            return Err(PairError::Organ(breach(format!(
                "适配器重读的 {} 字节与本次重读条目不一致（两次读取之间工件发生变化）",
                member
            ))));
        }
        documents.push(decode_json(member, &raw)?);
    }
    let second = documents.pop().unwrap_or(JsonValue::Null);
    let first = documents.pop().unwrap_or(JsonValue::Null);
    Ok((first, second))
}

// ------------------------------------------------------- 2. structural diff
pub fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn set_leaf(out: &mut Vec<(String, JsonValue)>, pointer: &str, value: JsonValue) {
    if let Some(slot) = out.iter_mut().find(|(p, _)| p == pointer) {
        slot.1 = value;
    } else {
        out.push((pointer.to_string(), value));
    }
}

fn flatten_leaves(node: &JsonValue, pointer: &str, out: &mut Vec<(String, JsonValue)>) {
    match node {
        JsonValue::Object(pairs) => {
            if pairs.is_empty() {
                set_leaf(out, pointer, JsonValue::str(EMPTY_OBJECT));
            }
            for (key, value) in pairs {
                let child = format!("{}/{}", pointer, escape_pointer_token(key));
                flatten_leaves(value, &child, out);
            }
        }
        JsonValue::Array(items) => {
            if items.is_empty() {
                set_leaf(out, pointer, JsonValue::str(EMPTY_ARRAY));
            }
            for (index, value) in items.iter().enumerate() {
                let child = format!("{}/{}", pointer, index);
                flatten_leaves(value, &child, out);
            }
        }
        other => set_leaf(out, pointer, other.clone()),
    }
}

fn same_leaf(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Bool(a), JsonValue::Bool(b)) => a == b,
        (JsonValue::Int(a), JsonValue::Int(b)) => a == b,
        (JsonValue::BigInt(a), JsonValue::BigInt(b)) => a == b,
        (JsonValue::Float(a), JsonValue::Float(b)) => a == b,
        (JsonValue::Str(a), JsonValue::Str(b)) => a == b,
        _ => false,
    }
}

// ---------------------------------------------------- 3. value-family tags
fn last_segment(pointer: &str) -> &str {
    match pointer.rfind('/') {
        Some(index) => &pointer[index + 1..],
        None => pointer,
    }
}

fn path_hint(pointer: &str) -> Option<&'static str> {
    let lowered = last_segment(pointer).to_lowercase();
    if QUANTITY_MARKERS.iter().any(|m| pointer.contains(m)) {
        return Some("quantity");
    }
    if QUANTITY_SEGMENTS.iter().any(|s| lowered.contains(s)) {
        return Some("quantity");
    }
    if DURATION_SEGMENTS.iter().any(|s| lowered.contains(s)) {
        return Some("duration");
    }
    None
}

fn quantity_of(text: &str) -> (Option<cfg_value::Frac>, Option<String>) {
    match cfg_value::parse_quantity(&JsonValue::str(text)) {
        Ok(value) => (Some(value), None),
        Err(cfg_value::EvalErr::Indeterminate(reason)) => (None, Some(py_str(&reason))),
        Err(cfg_value::EvalErr::Value(_)) => (None, None),
    }
}

fn duration_of(text: &str) -> Option<cfg_value::Frac> {
    cfg_value::parse_duration(&JsonValue::str(text)).ok()
}

fn is_decimal_literal(text: &str) -> bool {
    // ^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
        i += 1;
    }
    let int_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    if i < chars.len() && chars[i] == '.' {
        let dot = i;
        i += 1;
        let frac_start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let frac_digits = i - frac_start;
        if int_digits == 0 && frac_digits == 0 {
            let _ = dot;
            return false;
        }
    } else if int_digits == 0 {
        return false;
    }
    if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
        i += 1;
        if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
            i += 1;
        }
        let exp_start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == chars.len()
}

fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn decimal_of(text: &str) -> Option<cfg_value::Frac> {
    let stripped = py_strip(text);
    if !is_decimal_literal(stripped) {
        return None;
    }
    cfg_value::parse_decimal(&JsonValue::str(stripped)).ok()
}

fn number_text(value: &JsonValue) -> String {
    match value {
        JsonValue::Int(i) => i.to_string(),
        JsonValue::BigInt(s) => s.clone(),
        JsonValue::Float(f) => json::format_float_python(*f),
        JsonValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        other => json::py_str(other),
    }
}

fn text_node(pointer: &str, text: &str) -> JsonValue {
    if text.is_empty() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("null")),
            ("state", JsonValue::str("empty")),
        ]);
    }
    let hint = path_hint(pointer);
    let (quantity, quantity_reason) = quantity_of(text);
    let duration = duration_of(text);
    let decimal = decimal_of(text);
    if decimal.is_some() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("decimal")),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if hint == Some("quantity") && quantity.is_some() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("quantity")),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if hint == Some("duration") && duration.is_some() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("duration")),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if let (Some(q), Some(d)) = (&quantity, &duration) {
        if cfg_value::frac_cmp(q, d) == Ordering::Equal {
            return JsonValue::obj(vec![
                ("family", JsonValue::str("quantity")),
                ("raw", JsonValue::str(text)),
            ]);
        }
        return JsonValue::obj(vec![
            ("family", JsonValue::str("unknown")),
            ("reason", JsonValue::str(cfg_value::REASON_AMBIGUOUS_UNIT)),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if quantity.is_some() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("quantity")),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if duration.is_some() {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("duration")),
            ("raw", JsonValue::str(text)),
        ]);
    }
    if let Some(reason) = quantity_reason {
        return JsonValue::obj(vec![
            ("family", JsonValue::str("unknown")),
            ("reason", JsonValue::str(reason)),
            ("raw", JsonValue::str(text)),
        ]);
    }
    JsonValue::obj(vec![
        ("family", JsonValue::str("string")),
        ("raw", JsonValue::str(text)),
    ])
}

fn value_node(pointer: &str, value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Null => JsonValue::obj(vec![
            ("family", JsonValue::str("null")),
            ("state", JsonValue::str("null")),
        ]),
        JsonValue::Bool(b) => JsonValue::obj(vec![
            ("family", JsonValue::str("bool")),
            ("raw", JsonValue::str(if *b { "true" } else { "false" })),
        ]),
        JsonValue::Float(f) if !f.is_finite() => JsonValue::obj(vec![
            ("family", JsonValue::str("unknown")),
            ("reason", JsonValue::str(NON_FINITE_REASON)),
            ("raw", JsonValue::str(number_text(value))),
        ]),
        JsonValue::Int(_) | JsonValue::BigInt(_) | JsonValue::Float(_) => JsonValue::obj(vec![
            ("family", JsonValue::str("decimal")),
            ("raw", JsonValue::str(number_text(value))),
        ]),
        other => text_node(pointer, &py_str(other)),
    }
}

pub fn diff_trees(old: &JsonValue, new: &JsonValue) -> Vec<JsonValue> {
    let mut old_leaves: Vec<(String, JsonValue)> = Vec::new();
    let mut new_leaves: Vec<(String, JsonValue)> = Vec::new();
    flatten_leaves(old, "", &mut old_leaves);
    flatten_leaves(new, "", &mut new_leaves);
    let mut pointers: Vec<String> = Vec::new();
    for (p, _) in old_leaves.iter().chain(new_leaves.iter()) {
        if !pointers.iter().any(|x| x == p) {
            pointers.push(p.clone());
        }
    }
    pointers.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut entries: Vec<JsonValue> = Vec::new();
    for pointer in pointers {
        let left = old_leaves
            .iter()
            .find(|(p, _)| *p == pointer)
            .map(|(_, v)| v);
        let right = new_leaves
            .iter()
            .find(|(p, _)| *p == pointer)
            .map(|(_, v)| v);
        match (left, right) {
            (Some(l), Some(r)) => {
                if same_leaf(l, r) {
                    continue;
                }
                entries.push(JsonValue::obj(vec![
                    ("path", JsonValue::str(pointer.clone())),
                    ("kind", JsonValue::str("changed")),
                    ("left", value_node(&pointer, l)),
                    ("right", value_node(&pointer, r)),
                ]));
            }
            (None, Some(r)) => entries.push(JsonValue::obj(vec![
                ("path", JsonValue::str(pointer.clone())),
                ("kind", JsonValue::str("added")),
                ("left", JsonValue::Null),
                ("right", value_node(&pointer, r)),
            ])),
            (Some(l), None) => entries.push(JsonValue::obj(vec![
                ("path", JsonValue::str(pointer.clone())),
                ("kind", JsonValue::str("removed")),
                ("left", value_node(&pointer, l)),
                ("right", JsonValue::Null),
            ])),
            (None, None) => {}
        }
    }
    entries
}

pub fn build_subject(artifact: &str, reading: &Reading) -> Result<JsonValue, PairError> {
    let (old, new) = load_pair(artifact, reading)?;
    let entries = diff_trees(&old, &new);
    Ok(JsonValue::obj(vec![
        ("entries", JsonValue::Array(entries)),
        ("params", JsonValue::obj(vec![])),
    ]))
}
