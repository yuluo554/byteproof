//! Organ `media-type-check`: parsed MIME artifacts -> defect ledger.
//!
//! 1:1 port of `src/byteproof/auditors/media_type_check/{spec,detectors,audit}.py`.
//! 19 rules (header width / encoded-words / transfer encoding / container /
//! attribution); severity -> verdict translation lives in one place.

use crate::records::{rec, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{format_float_python, py_repr_str, JsonValue};
use organ_core::ledger::Record;
use std::collections::{HashMap, HashSet};

const PARAM_FIELDS: [&str; 7] = [
    "max_depth",
    "max_boundary_chars",
    "max_header_line_octets",
    "max_encoded_word_chars",
    "max_encoded_header_line",
    "max_qp_line_octets",
    "max_body_line_octets",
];

const KNOWN_CTE: [&str; 5] = ["7bit", "8bit", "binary", "quoted-printable", "base64"];
const HEX: &str = "0123456789ABCDEFabcdef";
const BASE64_ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

// ---------------------------------------------------------------------------
// Python string helpers
// ---------------------------------------------------------------------------
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn py_split_ws(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if is_py_space(c) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Python `str.splitlines()`: \n, \r, \r\n, \v, \f, \x1c-\x1e, \x85,
/// \u2028, \u2029; a trailing break does not yield a final empty line.
fn py_splitlines(s: &str) -> Vec<String> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if matches!(
            c,
            '\n' | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        ) {
            out.push(std::mem::take(&mut cur));
            i += 1;
        } else if c == '\r' {
            out.push(std::mem::take(&mut cur));
            i += 1;
            if i < cs.len() && cs[i] == '\n' {
                i += 1;
            }
        } else {
            cur.push(c);
            i += 1;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Python `float(s)`.
fn py_float(s: &str) -> Result<f64, OrganError> {
    let trimmed = py_strip(s);
    let mut body = trimmed.to_string();
    let mut ok = !body.is_empty();
    if ok && body.contains('_') {
        // Python allows underscores between digits only.
        let cs: Vec<char> = body.chars().collect();
        let mut cleaned = String::new();
        for (i, c) in cs.iter().enumerate() {
            if *c == '_' {
                let prev = if i > 0 { Some(cs[i - 1]) } else { None };
                let next = cs.get(i + 1).copied();
                if prev.map(|c| c.is_ascii_digit()).unwrap_or(false)
                    && next.map(|c| c.is_ascii_digit()).unwrap_or(false)
                {
                    continue;
                }
                ok = false;
                break;
            }
            cleaned.push(*c);
        }
        if ok {
            body = cleaned;
        }
    }
    if ok {
        let lower = body.to_ascii_lowercase();
        let (sign, rest) = match lower.strip_prefix('-') {
            Some(r) => (-1.0f64, r.to_string()),
            None => match lower.strip_prefix('+') {
                Some(r) => (1.0f64, r.to_string()),
                None => (1.0f64, lower.clone()),
            },
        };
        if rest == "inf" || rest == "infinity" {
            return Ok(sign * f64::INFINITY);
        }
        if rest == "nan" {
            return Ok(f64::NAN);
        }
        if let Ok(v) = body.trim().parse::<f64>() {
            return Ok(v);
        }
    }
    Err(OrganError::value_error(format!(
        "could not convert string to float: {}",
        py_repr_str(s)
    )))
}

// ---------------------------------------------------------------------------
// spec: params surface
// ---------------------------------------------------------------------------
#[derive(Clone)]
struct Params {
    values: Vec<(&'static str, i64)>,
}

impl Params {
    fn get(&self, name: &str) -> i64 {
        self.values
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    }
}

fn default_params() -> Vec<(&'static str, i64)> {
    vec![
        ("max_depth", 32),
        ("max_boundary_chars", 70),
        ("max_header_line_octets", 998),
        ("max_encoded_word_chars", 75),
        ("max_encoded_header_line", 76),
        ("max_qp_line_octets", 76),
        ("max_body_line_octets", 998),
    ]
}

fn coerce_int(value: &JsonValue, label: &str) -> Result<i64, OrganError> {
    let (num, repr_val): (f64, String) = match value {
        JsonValue::Null => {
            return Err(OrganError::value_error(format!(
                "{} 必须是整数，不能是 null",
                label
            )))
        }
        JsonValue::Str(s) => {
            let f = py_float(s)?;
            (f, format_float_python(f))
        }
        JsonValue::Bool(_) => {
            return Err(OrganError::value_error(format!(
                "{} 必须是整数，得到 {}",
                label,
                value.py_repr()
            )))
        }
        JsonValue::Int(i) => (*i as f64, value.py_repr()),
        JsonValue::Float(f) => (*f, value.py_repr()),
        other => {
            return Err(OrganError::value_error(format!(
                "{} 必须是整数，得到 {}",
                label,
                other.py_repr()
            )))
        }
    };
    if !num.is_finite() {
        return Err(if num.is_nan() {
            OrganError::value_error("cannot convert float NaN to integer")
        } else {
            OrganError::input("OverflowError", "cannot convert float infinity to integer")
        });
    }
    let truncated = num.trunc();
    if num != truncated {
        return Err(OrganError::value_error(format!(
            "{} 必须是整数值，得到 {}",
            label, repr_val
        )));
    }
    if truncated < 1.0 {
        return Err(OrganError::value_error(format!(
            "{} 必须 >= 1，得到 {}",
            label, repr_val
        )));
    }
    if truncated > 9.007199254740992e15 {
        return Err(OrganError::value_error(format!(
            "{} 必须是整数值，得到 {}",
            label, repr_val
        )));
    }
    Ok(truncated as i64)
}

fn resolve_params(params: Option<&JsonValue>) -> Result<Params, OrganError> {
    let mut resolved = default_params();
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
                    .filter(|k| !PARAM_FIELDS.contains(k))
                    .collect();
                unknown.sort_unstable();
                unknown.dedup();
                if !unknown.is_empty() {
                    return Err(OrganError::value_error(format!(
                        "未知的 params 键：{}",
                        unknown.join(", ")
                    )));
                }
                for (key, value) in obj {
                    for slot in resolved.iter_mut() {
                        if slot.0 == key.as_str() {
                            let coerced = coerce_int(value, slot.0)?;
                            slot.1 = coerced;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(Params { values: resolved })
}

fn dumped_params(params: &Params) -> JsonValue {
    let pairs: Vec<(String, JsonValue)> = params
        .values
        .iter()
        .map(|(k, v)| (k.to_string(), JsonValue::Int(*v)))
        .collect();
    JsonValue::obj_owned(pairs)
}

fn severity_for(rule_id: &str) -> &'static str {
    match rule_id {
        "MC-B01" => "blocker",
        "MC-H07" | "MC-T07" => "major",
        "MC-B02" | "MC-H01" | "MC-H02" | "MC-H03" | "MC-T05" | "MC-T06" => "minor",
        _ => "note",
    }
}

fn verdict_for(rule_id: &str) -> &'static str {
    match severity_for(rule_id) {
        "blocker" | "major" => ERROR,
        "minor" => WARN,
        _ => INFO,
    }
}

// ---------------------------------------------------------------------------
// detectors
// ---------------------------------------------------------------------------
struct Finding {
    rule_id: &'static str,
    detail: String,
    evidence: Vec<(String, JsonValue)>,
}

fn ev(pairs: Vec<(&str, JsonValue)>) -> Vec<(String, JsonValue)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// `dict[key] = value`: overwrite in place, append when the key is new.
fn py_set(entries: &mut Vec<(String, JsonValue)>, key: &str, value: JsonValue) {
    if let Some(slot) = entries.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    } else {
        entries.push((key.to_string(), value));
    }
}

struct EncodedWord {
    text: String,
    encoded_text: String,
}

fn encoded_words(value: &str) -> Vec<EncodedWord> {
    let cs: Vec<char> = value.chars().collect();
    let len = cs.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < len {
        if cs[i] == '=' && cs[i + 1] == '?' {
            let mut j = i + 2;
            let g1_start = j;
            while j < len && cs[j] != '?' {
                j += 1;
            }
            if j >= len || j == g1_start {
                i += 1;
                continue;
            }
            j += 1; // '?'
            if j >= len {
                i += 1;
                continue;
            }
            let enc = cs[j];
            if !matches!(enc, 'B' | 'b' | 'Q' | 'q') {
                i += 1;
                continue;
            }
            j += 1;
            if j >= len || cs[j] != '?' {
                i += 1;
                continue;
            }
            j += 1;
            let g3_start = j;
            while j < len && cs[j] != '?' {
                j += 1;
            }
            if j >= len || j + 1 >= len || cs[j + 1] != '=' {
                i += 1;
                continue;
            }
            let end = j + 2;
            let text: String = cs[i..end].iter().collect();
            let encoded_text: String = cs[g3_start..j].iter().collect();
            out.push(EncodedWord { text, encoded_text });
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn strip_encoded_words(value: &str) -> String {
    let cs: Vec<char> = value.chars().collect();
    let len = cs.len();
    let mut out = String::new();
    let mut i = 0;
    while i < len {
        if cs[i] == '=' && i + 1 < len && cs[i + 1] == '?' {
            let mut j = i + 2;
            let g1_start = j;
            while j < len && cs[j] != '?' {
                j += 1;
            }
            let mut matched = false;
            if !(j >= len || j == g1_start) {
                j += 1;
                if j < len && matches!(cs[j], 'B' | 'b' | 'Q' | 'q') {
                    j += 1;
                    if j < len && cs[j] == '?' {
                        j += 1;
                        while j < len && cs[j] != '?' {
                            j += 1;
                        }
                        if j < len && j + 1 < len && cs[j + 1] == '=' {
                            i = j + 2;
                            matched = true;
                        }
                    }
                }
            }
            if matched {
                continue;
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
                | '-'
        )
}

/// ``type/sub; a=b; c="d"`` -> ``(type/sub, {a: b, c: d})``.
fn split_media_type(value: &str) -> (String, Vec<(String, String)>) {
    let cs: Vec<char> = value.chars().collect();
    let len = cs.len();
    let main: String = {
        let head: String = value.split(';').next().unwrap_or("").to_string();
        py_strip(&head).to_lowercase()
    };
    let mut params: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < len {
        if cs[i] != ';' {
            i += 1;
            continue;
        }
        // try match at i
        let mut j = i + 1;
        while j < len && is_py_space(cs[j]) {
            j += 1;
        }
        let name_start = j;
        while j < len && is_token_char(cs[j]) {
            j += 1;
        }
        if j == name_start {
            i += 1;
            continue;
        }
        let name: String = cs[name_start..j].iter().collect();
        while j < len && is_py_space(cs[j]) {
            j += 1;
        }
        if j >= len || cs[j] != '=' {
            i += 1;
            continue;
        }
        j += 1;
        while j < len && is_py_space(cs[j]) {
            j += 1;
        }
        // group 2: ("[^"]*"|[^;]*)
        let (raw, end) = if j < len && cs[j] == '"' {
            let mut k = j + 1;
            while k < len && cs[k] != '"' {
                k += 1;
            }
            if k < len {
                (cs[j..=k].iter().collect::<String>(), k + 1)
            } else {
                let mut k = j;
                while k < len && cs[k] != ';' {
                    k += 1;
                }
                (cs[j..k].iter().collect::<String>(), k)
            }
        } else {
            let mut k = j;
            while k < len && cs[k] != ';' {
                k += 1;
            }
            (cs[j..k].iter().collect::<String>(), k)
        };
        let name_key = py_strip(&name).to_lowercase();
        let mut raw_s = py_strip(&raw).to_string();
        if raw_s.chars().count() >= 2 && raw_s.starts_with('"') && raw_s.ends_with('"') {
            let inner: Vec<char> = raw_s.chars().collect();
            raw_s = inner[1..inner.len() - 1].iter().collect();
        }
        if let Some(slot) = params.iter_mut().find(|(k, _)| *k == name_key) {
            slot.1 = raw_s;
        } else {
            params.push((name_key, raw_s));
        }
        i = end;
    }
    (main, params)
}

fn line_octets(name: &str, value: &str) -> usize {
    let joined = format!("{}: {}", name, value);
    joined.len()
}

fn header_map(headers: &[(String, String)]) -> HashMap<String, Vec<String>> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for (name, value) in headers {
        let key = py_strip(name).to_lowercase();
        found.entry(key).or_default().push(value.clone());
    }
    found
}

fn is_multipart_prefix(s: &str) -> bool {
    s.starts_with("multipart/")
}

// ---------------------------------------------------------------------------
// audit parts (input envelope)
// ---------------------------------------------------------------------------
enum Body {
    Text(String),
    Other,
}

impl Body {
    fn octets(&self) -> Result<Vec<u8>, OrganError> {
        match self {
            Body::Text(s) => Ok(s.as_bytes().to_vec()),
            Body::Other => Err(OrganError::value_error("part.body 必须是字符串或字节数组")),
        }
    }
}

struct Part {
    path: String,
    content_type: String,
    content_type_header: Option<JsonValue>,
    boundary: Option<String>,
    headers: Vec<(String, String)>,
    body: Body,
}

fn parse_parts(subject: &JsonValue) -> Result<Vec<Part>, OrganError> {
    let raw = match subject.get("parts").and_then(|v| v.as_array()) {
        Some(a) => a,
        None => return Err(OrganError::value_error("parts 必须是数组")),
    };
    if raw.is_empty() {
        return Err(OrganError::value_error("parts 为空：没有可审的部件"));
    }
    let mut parts = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    for (index, item) in raw.iter().enumerate() {
        let position = index + 1;
        if item.as_object().is_none() {
            return Err(OrganError::value_error(format!(
                "parts[{}] 必须是对象",
                position
            )));
        }
        let path_raw = item.get("path").and_then(|v| v.as_str());
        let path = match path_raw {
            Some(p) if !py_strip(p).is_empty() => py_strip(p).to_string(),
            _ => {
                return Err(OrganError::value_error(format!(
                    "parts[{}].path 必须是非空字符串",
                    position
                )))
            }
        };
        if seen_paths.contains(&path) {
            return Err(OrganError::value_error(format!(
                "parts 里路径重复：{}（位置不唯一）",
                py_repr_str(&path)
            )));
        }
        seen_paths.insert(path.clone());
        let content_type_raw = item.get("content_type").and_then(|v| v.as_str());
        let content_type = match content_type_raw {
            Some(c) if !py_strip(c).is_empty() => py_strip(c).to_string(),
            _ => {
                return Err(OrganError::value_error(format!(
                    "parts[{}].content_type 必须是非空字符串",
                    position
                )))
            }
        };
        let boundary = match item.get("boundary") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.clone()),
            Some(_) => {
                return Err(OrganError::value_error(format!(
                    "parts[{}].boundary 必须是字符串或 null",
                    position
                )))
            }
        };
        let headers_val = item.get("headers");
        let mut cleaned_headers: Vec<(String, String)> = Vec::new();
        match headers_val {
            None => {}
            Some(JsonValue::Array(items)) => {
                for (header_index, header) in items.iter().enumerate() {
                    let hpos = header_index + 1;
                    if header.as_object().is_none() {
                        return Err(OrganError::value_error(format!(
                            "parts[{}].headers[{}] 必须是对象",
                            position, hpos
                        )));
                    }
                    let name = header.get("name").and_then(|v| v.as_str());
                    let name = match name {
                        Some(n) if !py_strip(n).is_empty() => py_strip(n).to_string(),
                        _ => {
                            return Err(OrganError::value_error(format!(
                                "parts[{}].headers[{}].name 必须是非空字符串",
                                position, hpos
                            )))
                        }
                    };
                    let value = match header.get("value").and_then(|v| v.as_str()) {
                        Some(v) => v.to_string(),
                        None => {
                            return Err(OrganError::value_error(format!(
                                "parts[{}].headers[{}].value 必须是字符串",
                                position, hpos
                            )))
                        }
                    };
                    cleaned_headers.push((name, value));
                }
            }
            Some(_) => {
                return Err(OrganError::value_error(format!(
                    "parts[{}].headers 必须是数组",
                    position
                )))
            }
        }
        if !item.contains_key("body") {
            return Err(OrganError::value_error(format!(
                "parts[{}] 缺必填字段 body（无正文请显式写空串）",
                position
            )));
        }
        let body_val = item.get("body").unwrap_or(&JsonValue::Null);
        let body = match body_val {
            JsonValue::Null => Body::Text(String::new()),
            JsonValue::Str(s) => Body::Text(s.clone()),
            JsonValue::Array(_) => Body::Other,
            _ => {
                return Err(OrganError::value_error(format!(
                    "parts[{}].body 必须是字符串 / 字节数组",
                    position
                )))
            }
        };
        parts.push(Part {
            path,
            content_type,
            content_type_header: item.get("content_type_header").cloned(),
            boundary,
            headers: cleaned_headers,
            body,
        });
    }
    Ok(parts)
}

// ---------------------------------------------------------------------------
// header rules
// ---------------------------------------------------------------------------
fn header_findings(part: &Part, params: &Params) -> Vec<Finding> {
    let mut built = Vec::new();
    let max_line = params.get("max_header_line_octets");
    let max_ew = params.get("max_encoded_word_chars");
    let max_ew_line = params.get("max_encoded_header_line");
    for (name, value) in &part.headers {
        let octets = line_octets(name, value) as i64;
        if octets > max_line {
            built.push(Finding {
                rule_id: "MC-H07",
                detail: format!("头行 {} octets 超过 {}：{}", octets, max_line, name),
                evidence: ev(vec![
                    ("header", JsonValue::str(name.clone())),
                    ("octets", JsonValue::Int(octets)),
                    ("max_header_line_octets", JsonValue::Int(max_line)),
                ]),
            });
            continue;
        }
        let words = encoded_words(value);
        for word in &words {
            let wlen = word.text.chars().count() as i64;
            if wlen > max_ew {
                built.push(Finding {
                    rule_id: "MC-H01",
                    detail: format!("encoded-word 长 {} 字符，超过 {}", wlen, max_ew),
                    evidence: ev(vec![
                        ("header", JsonValue::str(name.clone())),
                        ("encoded_word_chars", JsonValue::Int(wlen)),
                        ("max_encoded_word_chars", JsonValue::Int(max_ew)),
                    ]),
                });
            }
        }
        let chars = name.chars().count() as i64 + 2 + value.chars().count() as i64;
        if !words.is_empty() && chars > max_ew_line {
            built.push(Finding {
                rule_id: "MC-H02",
                detail: format!("含 encoded-word 的头行长 {}，超过 {}", chars, max_ew_line),
                evidence: ev(vec![
                    ("header", JsonValue::str(name.clone())),
                    ("chars", JsonValue::Int(chars)),
                    ("max_encoded_header_line", JsonValue::Int(max_ew_line)),
                ]),
            });
        }
        for word in &words {
            if word.encoded_text.chars().any(is_py_space) {
                built.push(Finding {
                    rule_id: "MC-H03",
                    detail: format!(
                        "encoded-word 的 encoded-text 内含空白：{}",
                        py_repr_str(&word.text)
                    ),
                    evidence: ev(vec![
                        ("header", JsonValue::str(name.clone())),
                        ("encoded_word", JsonValue::str(word.text.clone())),
                    ]),
                });
            }
        }
        let bare = strip_encoded_words(value);
        let non_ascii: Vec<char> = bare.chars().filter(|c| (*c as u32) > 0x7F).collect();
        if !non_ascii.is_empty() {
            let first = non_ascii[0] as u32;
            built.push(Finding {
                rule_id: "MC-H08",
                detail: format!(
                    "头值含 {} 个未编码的非 ASCII 字节（首个 U+{:04X}）",
                    non_ascii.len(),
                    first
                ),
                evidence: ev(vec![
                    ("header", JsonValue::str(name.clone())),
                    ("non_ascii_count", JsonValue::Int(non_ascii.len() as i64)),
                    ("first_codepoint", JsonValue::Int(first as i64)),
                ]),
            });
        }
    }
    built
}

// ---------------------------------------------------------------------------
// transfer encoding rules
// ---------------------------------------------------------------------------
fn cte_of(headers_map: &HashMap<String, Vec<String>>) -> Option<String> {
    match headers_map.get("content-transfer-encoding") {
        Some(values) if !values.is_empty() => Some(py_strip(&values[0]).to_lowercase()),
        _ => None,
    }
}

fn has_invalid_escape(line: &str, is_last: bool) -> bool {
    let cs: Vec<char> = line.chars().collect();
    let len = cs.len();
    let mut index = 0;
    while index < len {
        if cs[index] != '=' {
            index += 1;
            continue;
        }
        if index == len - 1 {
            if is_last {
                return false;
            }
            index += 1;
            continue;
        }
        let pair: String = cs[index + 1..(index + 3).min(len)].iter().collect();
        if pair.chars().count() < 2 || pair.chars().any(|c| !HEX.contains(c)) {
            return true;
        }
        index += 3;
    }
    false
}

fn transfer_findings(
    part: &Part,
    params: &Params,
    headers_map: &HashMap<String, Vec<String>>,
) -> Result<Vec<Finding>, OrganError> {
    let mut built = Vec::new();
    let declared = cte_of(headers_map);
    let body = part.body.octets()?;
    let text = String::from_utf8_lossy(&body).to_string();

    if let Some(decl) = &declared {
        if !KNOWN_CTE.contains(&decl.as_str()) {
            built.push(Finding {
                rule_id: "MC-T08",
                detail: format!("未知 CTE 取值 {}（无法做交叉校验）", py_repr_str(decl)),
                evidence: ev(vec![(
                    "content_transfer_encoding",
                    JsonValue::str(decl.clone()),
                )]),
            });
            return Ok(built);
        }
    }

    let eight_bit = body.iter().filter(|b| **b > 0x7F).count();
    if declared.is_none() && eight_bit > 0 {
        built.push(Finding {
            rule_id: "MC-T10",
            detail: format!("未声明 CTE（缺省 7bit）但正文含 {} 个 8bit 字节", eight_bit),
            evidence: ev(vec![("eight_bit_bytes", JsonValue::Int(eight_bit as i64))]),
        });
    }

    let is_7or8 = matches!(declared.as_deref(), Some("7bit") | Some("8bit"));
    if is_7or8 {
        let max_body = params.get("max_body_line_octets");
        for (idx, line) in py_splitlines(&text).iter().enumerate() {
            let octets = line.len() as i64;
            if octets > max_body {
                built.push(Finding {
                    rule_id: "MC-T09",
                    detail: format!("第 {} 行 {} octets 超过 {}", idx + 1, octets, max_body),
                    evidence: ev(vec![
                        ("line", JsonValue::Int(idx as i64 + 1)),
                        ("octets", JsonValue::Int(octets)),
                        ("max_body_line_octets", JsonValue::Int(max_body)),
                    ]),
                });
            }
        }
    }

    if declared.as_deref() == Some("base64") {
        let cleaned: String = py_split_ws(&text).concat();
        let stripped = cleaned.trim_end_matches('=');
        if cleaned.chars().any(|c| !BASE64_ALPHABET.contains(c)) {
            let mut bad: Vec<char> = cleaned
                .chars()
                .filter(|c| !BASE64_ALPHABET.contains(*c))
                .collect();
            bad.sort_unstable();
            bad.dedup();
            built.push(Finding {
                rule_id: "MC-T04",
                detail: format!(
                    "base64 正文出现字母表外字符 {} 种（RFC 2045 §6.8 要求忽略）",
                    bad.len()
                ),
                evidence: ev(vec![(
                    "bad_chars",
                    JsonValue::str(bad.iter().collect::<String>()),
                )]),
            });
            return Ok(built);
        }
        let clen = cleaned.chars().count();
        let slen = stripped.chars().count();
        let padding = clen - slen;
        let interior = stripped.contains('=');
        if padding > 2 || interior {
            built.push(Finding {
                rule_id: "MC-T02",
                detail: format!("base64 填充非法（{} 个 '='，且必须只出现在末尾）", padding),
                evidence: ev(vec![
                    ("padding", JsonValue::Int(padding as i64)),
                    ("interior_padding", JsonValue::Bool(interior)),
                ]),
            });
        }
        if clen % 4 != 0 {
            built.push(Finding {
                rule_id: "MC-T03",
                detail: format!("base64 字符数 {} 不是 4 的倍数", clen),
                evidence: ev(vec![("chars", JsonValue::Int(clen as i64))]),
            });
        }
    }

    if declared.as_deref() == Some("quoted-printable") {
        let lines = py_splitlines(&text);
        let max_qp = params.get("max_qp_line_octets");
        let total = lines.len();
        for (idx, line) in lines.iter().enumerate() {
            if has_invalid_escape(line, idx + 1 == total) {
                built.push(Finding {
                    rule_id: "MC-T07",
                    detail: format!("第 {} 行 QP 非法转义（'=' 后不是两位十六进制）", idx + 1),
                    evidence: ev(vec![
                        ("line", JsonValue::Int(idx as i64 + 1)),
                        (
                            "text",
                            JsonValue::str(line.chars().take(40).collect::<String>()),
                        ),
                    ]),
                });
                continue;
            }
            let octets = line.len() as i64;
            if octets > max_qp {
                built.push(Finding {
                    rule_id: "MC-T05",
                    detail: format!("第 {} 行 {} octets 超过 {}", idx + 1, octets, max_qp),
                    evidence: ev(vec![
                        ("line", JsonValue::Int(idx as i64 + 1)),
                        ("octets", JsonValue::Int(octets)),
                        ("max_qp_line_octets", JsonValue::Int(max_qp)),
                    ]),
                });
            }
        }
        if let Some(last) = lines.last() {
            if last.ends_with('=') && !text.ends_with('\n') {
                built.push(Finding {
                    rule_id: "MC-T06",
                    detail: "QP 末行以 '=' 结尾但已无下一行（悬空软换行）".to_string(),
                    evidence: ev(vec![
                        ("line", JsonValue::Int(total as i64)),
                        ("soft_break", JsonValue::Bool(true)),
                    ]),
                });
            }
        }
    }
    Ok(built)
}

// ---------------------------------------------------------------------------
// container / attribution rules
// ---------------------------------------------------------------------------
fn depth_of(path: &str) -> i64 {
    let rest: String = match path.find('/') {
        Some(idx) => path[idx + 1..].to_string(),
        None => {
            if path.starts_with("msg#") {
                String::new()
            } else {
                path.to_string()
            }
        }
    };
    if rest.is_empty() {
        1
    } else {
        rest.split('.').count() as i64
    }
}

fn container_findings(part: &Part, params: &Params) -> Vec<Finding> {
    let mut built = Vec::new();
    let content_type = py_strip(&part.content_type).to_lowercase();
    let boundary = part.boundary.as_deref();
    let boundary_truthy = matches!(boundary, Some(b) if !b.is_empty());
    if is_multipart_prefix(&content_type) && !boundary_truthy {
        let sub = content_type
            .split_once('/')
            .map(|x| x.1)
            .unwrap_or("")
            .to_string();
        built.push(Finding {
            rule_id: "MC-B01",
            detail: format!("multipart/{} 缺 boundary 参数：树无法建立", sub),
            evidence: ev(vec![
                ("content_type", JsonValue::str(content_type.clone())),
                ("boundary", JsonValue::Null),
            ]),
        });
    }
    let max_boundary = params.get("max_boundary_chars");
    if let Some(b) = boundary {
        if !b.is_empty() {
            let blen = b.chars().count() as i64;
            if blen > max_boundary {
                built.push(Finding {
                    rule_id: "MC-B02",
                    detail: format!("boundary 长 {} 字符，超过 {}", blen, max_boundary),
                    evidence: ev(vec![
                        ("boundary_chars", JsonValue::Int(blen)),
                        ("max_boundary_chars", JsonValue::Int(max_boundary)),
                    ]),
                });
            }
        }
    }
    let depth = depth_of(&part.path);
    let max_depth = params.get("max_depth");
    if depth > max_depth {
        built.push(Finding {
            rule_id: "MC-B09",
            detail: format!(
                "嵌套深度 {} 超过 max_depth={}（RFC 未规定上限，策略项）",
                depth, max_depth
            ),
            evidence: ev(vec![
                ("depth", JsonValue::Int(depth)),
                ("max_depth", JsonValue::Int(max_depth)),
            ]),
        });
    }
    built
}

fn attribution_findings(
    part: &Part,
    headers_map: &HashMap<String, Vec<String>>,
) -> Result<Vec<Finding>, OrganError> {
    let mut built = Vec::new();
    let content_type = py_strip(&part.content_type).to_lowercase();
    let ct_value: String = match &part.content_type_header {
        Some(v) if v.truthy() => match v.as_str() {
            Some(s) => s.to_string(),
            None => {
                return Err(OrganError::input(
                    "AttributeError",
                    format!(
                        "'{}' object has no attribute 'split'",
                        if matches!(v, JsonValue::Array(_)) {
                            "list"
                        } else if matches!(v, JsonValue::Object(_)) {
                            "dict"
                        } else {
                            v.type_name()
                        }
                    ),
                ))
            }
        },
        _ => content_type.clone(),
    };
    let (_main, type_params) = split_media_type(&ct_value);

    let mut disposition: Option<String> = None;
    let mut disposition_params: Vec<(String, String)> = Vec::new();
    if let Some(vals) = headers_map.get("content-disposition") {
        if !vals.is_empty() {
            let (d, p) = split_media_type(&vals[0]);
            disposition = Some(d);
            disposition_params = p;
        }
    }

    let name = type_params
        .iter()
        .find(|(k, _)| k == "name")
        .map(|(_, v)| v.clone());
    let filename = disposition_params
        .iter()
        .find(|(k, _)| k == "filename")
        .map(|(_, v)| v.clone());

    let name_truthy = matches!(&name, Some(n) if !n.is_empty());
    let filename_truthy = matches!(&filename, Some(f) if !f.is_empty());

    if name_truthy && filename_truthy && name != filename {
        let n = name.clone().unwrap_or_default();
        let f = filename.clone().unwrap_or_default();
        built.push(Finding {
            rule_id: "MC-A02",
            detail: format!(
                "Content-Type 的 name={} 与 Content-Disposition 的 filename={} 不一致",
                py_repr_str(&n),
                py_repr_str(&f)
            ),
            evidence: ev(vec![
                ("name", JsonValue::str(n)),
                ("filename", JsonValue::str(f)),
            ]),
        });
    }
    if disposition.is_some() && !filename_truthy && !name_truthy {
        let d = disposition.clone().unwrap_or_default();
        built.push(Finding {
            rule_id: "MC-A03",
            detail: format!(
                "声明了 disposition={} 却没有任何 filename / name 参数（下游显示 Noname）",
                py_repr_str(&d)
            ),
            evidence: ev(vec![("disposition", JsonValue::str(d))]),
        });
    }
    if disposition.as_deref() == Some("inline") {
        let has_cid = match headers_map.get("content-id") {
            Some(vals) => !vals.is_empty(),
            None => false,
        };
        if !has_cid {
            let d = disposition.clone().unwrap_or_default();
            built.push(Finding {
                rule_id: "MC-A07",
                detail: "disposition 是 inline 却没有 Content-ID：正文无法用 cid: 引用它"
                    .to_string(),
                evidence: ev(vec![("disposition", JsonValue::str(d))]),
            });
        }
    }
    Ok(built)
}

fn audit_part(part: &Part, params: &Params) -> Result<Vec<Finding>, OrganError> {
    let map = header_map(&part.headers);
    let mut built = Vec::new();
    built.extend(header_findings(part, params));
    built.extend(transfer_findings(part, params, &map)?);
    built.extend(container_findings(part, params));
    built.extend(attribution_findings(part, &map)?);
    Ok(built)
}

// ---------------------------------------------------------------------------
// engine entry point
// ---------------------------------------------------------------------------
pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    if subject.as_object().is_none() {
        return Err(OrganError::value_error("输入必须是 JSON 对象"));
    }
    let params = resolve_params(subject.get("params"))?;
    let parts = parse_parts(subject)?;
    let dumped = dumped_params(&params);

    let mut records: Vec<Record> = Vec::new();
    for part in &parts {
        let findings = audit_part(part, &params)?;
        let mut seen: HashMap<&'static str, i64> = HashMap::new();
        for finding in findings {
            let counter = seen.entry(finding.rule_id).or_insert(0);
            *counter += 1;
            let label = format!("{}#{}", part.path, *counter);
            let rule_id = finding.rule_id;
            // Python builds `evidence = dict(finding.evidence)` then assigns the
            // derived keys, so an existing key (MC-B01 carries "content_type")
            // is overwritten in place instead of appended a second time.
            let mut evidence = finding.evidence.clone();
            py_set(&mut evidence, "rule_id", JsonValue::str(rule_id));
            py_set(
                &mut evidence,
                "severity",
                JsonValue::str(severity_for(rule_id)),
            );
            py_set(
                &mut evidence,
                "part_path",
                JsonValue::str(part.path.clone()),
            );
            py_set(
                &mut evidence,
                "content_type",
                JsonValue::str(part.content_type.clone()),
            );
            py_set(&mut evidence, "params", dumped.clone());
            records.push(rec(
                basis,
                rule_id,
                verdict_for(rule_id),
                &finding.detail,
                &label,
                evidence,
            )?);
        }
    }
    Ok(records)
}
