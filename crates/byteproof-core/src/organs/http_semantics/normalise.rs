//! Shared input normalisation, tool-face errors and time parsing.
//!
//! 1:1 port of `http_semantics/{errors,normalise,timeparse}.py`:
//!
//! * header names are lowercased, OWS-trimmed and checked against the RFC 9110
//!   token character set; values keep inner whitespace and only lose outer OWS;
//! * origins collapse to `scheme://host[:port]` with default ports dropped;
//! * exactly two time forms are accepted (ISO `YYYY-MM-DDTHH:MM:SSZ` with
//!   truncated fractional seconds, and IMF-fixdate with a consistent weekday);
//!   epoch seconds come from the civil-date formula, never from a clock.
//!
//! `JudgementError` is a `ValueError` subclass, so the CLI reports it as
//! `输入不合法：` (exit 2); its message is always `<code>: <detail>`.

use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::organs::mojibake_forensics::pyrepr::{py_repr_str, py_repr_value};

pub const OWS: &str = " \t";
pub const NULL_ORIGIN: &str = "null";
pub const METHOD_NAMES: [&str; 9] = [
    "GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "CONNECT", "TRACE",
];

// ------------------------------------------------------------------ tool-face errors

pub fn invalid_input(detail: impl AsRef<str>) -> OrganError {
    OrganError::value_error(format!("INVALID_INPUT: {}", detail.as_ref()))
}

pub fn invalid_header_name(name: &str) -> OrganError {
    OrganError::value_error(format!(
        "INVALID_HEADER_NAME: not an RFC 9110 token: {}",
        py_repr_str(name)
    ))
}

pub fn invalid_header_value(detail: &str) -> OrganError {
    OrganError::value_error(format!("INVALID_HEADER_VALUE: {}", detail))
}

pub fn invalid_time_format(value: &JsonValue) -> OrganError {
    OrganError::value_error(format!(
        "INVALID_TIME_FORMAT: expected YYYY-MM-DDTHH:MM:SSZ or an HTTP-date, got {}",
        py_repr_value(value)
    ))
}

pub fn unsupported_method(method: &str) -> OrganError {
    OrganError::value_error(format!(
        "UNSUPPORTED_METHOD: method not in the accepted set: {}",
        py_repr_str(method)
    ))
}

// ------------------------------------------------------------------ small text helpers

/// Python `text.strip(" \t")`.
#[inline]
pub fn strip_ows(text: &str) -> &str {
    text.trim_matches(|c| OWS.contains(c))
}

/// RFC 9110 section 5.6.2 tchar set, lowercase only (the caller lowercases first).
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            matches!(c,
                'a'..='z' | '0'..='9'
                | '!' | '#' | '$' | '%' | '&' | '\'' | '*' | '+' | '.' | '^' | '_' | '`' | '|' | '~' | '-')
        })
}

/// Python `str.isdigit()` for the ASCII digit case the judges accept.
pub fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Python floor division (rounds towards negative infinity).
pub fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

/// Python `%` (non-negative for positive divisors).
pub fn py_mod(a: i64, b: i64) -> i64 {
    let r = a % b;
    if r != 0 && ((r < 0) != (b < 0)) {
        r + b
    } else {
        r
    }
}

// ------------------------------------------------------------------ headers

pub type Headers = HashMap<String, Vec<String>>;

/// Python dict semantics for a JSON object: last duplicate wins, first position kept.
pub fn dedup_last(pairs: &[(String, JsonValue)]) -> Vec<(String, JsonValue)> {
    let mut out: Vec<(String, JsonValue)> = Vec::with_capacity(pairs.len());
    for (k, v) in pairs {
        match out.iter_mut().find(|(key, _)| key == k) {
            Some(slot) => slot.1 = v.clone(),
            None => out.push((k.clone(), v.clone())),
        }
    }
    out
}

pub fn normalise_header_name(name: &str) -> Result<String, OrganError> {
    let lowered = strip_ows(name).to_lowercase();
    if lowered.is_empty() || !is_token(&lowered) {
        return Err(invalid_header_name(name));
    }
    Ok(lowered)
}

/// `normalise_headers(headers, field)` -> `{lowercase_name: [values...]}`.
pub fn normalise_headers(headers: Option<&JsonValue>) -> Result<Headers, OrganError> {
    let mut collected: Headers = HashMap::new();
    let value = match headers {
        None | Some(JsonValue::Null) => return Ok(collected),
        Some(v) => v,
    };
    let pairs = match value.as_object() {
        Some(pairs) => pairs,
        None => {
            return Err(invalid_input(
                "expected an object of header name -> string or array",
            ))
        }
    };
    let entries = dedup_last(pairs);
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&a, &b| entries[a].0.cmp(&entries[b].0));
    for index in order {
        let (raw_name, raw_value) = &entries[index];
        let name = normalise_header_name(raw_name)?;
        let values: Vec<String> = match raw_value {
            JsonValue::Str(s) => vec![s.clone()],
            JsonValue::Array(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    match item.as_str() {
                        Some(s) => values.push(s.to_string()),
                        None => return Err(invalid_input("header values must be strings")),
                    }
                }
                values
            }
            _ => return Err(invalid_input("header value must be a string or an array")),
        };
        collected.entry(name).or_default().extend(values);
    }
    Ok(collected)
}

pub fn normalise_method(method: Option<&JsonValue>) -> Result<String, OrganError> {
    let text = match method.and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return Err(invalid_input("method must be a string")),
    };
    let upper = strip_ows(text).to_uppercase();
    if upper.is_empty() {
        return Err(invalid_input("method must not be empty"));
    }
    if !METHOD_NAMES.contains(&upper.as_str()) {
        return Err(unsupported_method(text));
    }
    Ok(upper)
}

pub fn first_value(headers: &Headers, name: &str) -> Option<String> {
    let values = headers.get(name)?;
    let first = values.first()?;
    Some(strip_ows(first).to_string())
}

pub fn split_comma_list(values: &[String]) -> Vec<String> {
    let mut pieces = Vec::new();
    for value in values {
        for piece in value.split(',') {
            let trimmed = strip_ows(piece);
            if !trimmed.is_empty() {
                pieces.push(trimmed.to_string());
            }
        }
    }
    pieces
}

/// Lowercase, de-duplicate, sort -- the single ordering rule for name lists.
pub fn header_name_list(names: &[String]) -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    for name in names {
        let stripped = strip_ows(name).to_lowercase();
        if !stripped.is_empty() {
            set.push(stripped);
        }
    }
    set.sort();
    set.dedup();
    set
}

pub fn headers_json(headers: &Headers) -> JsonValue {
    let mut names: Vec<&String> = headers.keys().collect();
    names.sort();
    JsonValue::obj_owned(
        names
            .into_iter()
            .map(|n| {
                (
                    n.clone(),
                    JsonValue::arr(
                        headers[n]
                            .iter()
                            .map(|v| JsonValue::str(v.clone()))
                            .collect(),
                    ),
                )
            })
            .collect(),
    )
}

// ------------------------------------------------------------------ URLs / origins

fn default_port(scheme: &str) -> Option<u32> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// `_split_url(url, field)` -> `(scheme, host, port)`.
fn split_url(url: Option<&JsonValue>) -> Result<(String, String, u32), OrganError> {
    let text_in = match url.and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return Err(invalid_input("url must be a string")),
    };
    let text = strip_ows(text_in);
    let marker = match text.find("://") {
        Some(i) if i > 0 => i,
        _ => return Err(invalid_input("url must be scheme://host[:port]")),
    };
    let scheme = text[..marker].to_lowercase();
    let port_default = match default_port(&scheme) {
        Some(p) => p,
        None => return Err(invalid_input("only http and https are supported")),
    };
    let mut rest: &str = &text[marker + 3..];
    for delimiter in ['/', '?', '#'] {
        if let Some(cut) = rest.find(delimiter) {
            rest = &rest[..cut];
        }
    }
    if rest.is_empty() {
        return Err(invalid_input("url has no host"));
    }
    let mut port = port_default;
    let mut host: &str = rest;
    if let Some(pos) = rest.rfind(':') {
        let port_text = &rest[pos + 1..];
        host = &rest[..pos];
        if !is_digits(port_text) {
            return Err(invalid_input("url port must be numeric"));
        }
        let parsed: u64 = port_text.parse().unwrap_or(u64::MAX);
        if parsed == 0 || parsed > 65535 {
            return Err(invalid_input("url port is out of range"));
        }
        port = parsed as u32;
        if host.is_empty() {
            return Err(invalid_input("url has no host"));
        }
    }
    Ok((scheme, host.to_lowercase(), port))
}

pub fn serialise_origin(url: Option<&JsonValue>) -> Result<String, OrganError> {
    let (scheme, host, port) = split_url(url)?;
    if Some(port) == default_port(&scheme) {
        Ok(format!("{}://{}", scheme, host))
    } else {
        Ok(format!("{}://{}:{}", scheme, host, port))
    }
}

/// `origin_key(value)` -> `None` (same-origin request), `"null"`, or a serialised origin.
pub fn origin_key(value: Option<&JsonValue>) -> Result<Option<String>, OrganError> {
    let v = match value {
        None | Some(JsonValue::Null) => return Ok(None),
        Some(v) => v,
    };
    let text = match v.as_str() {
        Some(s) => s,
        None => return Err(invalid_input("origin must be a string or null")),
    };
    let trimmed = strip_ows(text);
    if trimmed.to_lowercase() == NULL_ORIGIN {
        return Ok(Some(NULL_ORIGIN.to_string()));
    }
    match serialise_origin(Some(&JsonValue::str(trimmed.to_string()))) {
        Ok(origin) => Ok(Some(origin)),
        Err(_) => Err(invalid_input(
            "origin must be scheme://host[:port] or the literal null",
        )),
    }
}

// ------------------------------------------------------------------ hashing

pub fn sha256_prefix(text: &str, length: usize) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex.chars().take(length).collect()
}

// ------------------------------------------------------------------ time parsing

pub const ISO_FORM: &str = "iso8601";
pub const HTTP_DATE_FORM: &str = "http-date";

const MONTH_LENGTHS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
const WEEKDAY_NAMES: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn month_length(year: i64, month: i64) -> i64 {
    if month == 2 && is_leap(year) {
        return 29;
    }
    MONTH_LENGTHS[(month - 1) as usize]
}

/// Howard Hinnant's `days_from_civil` (whole days from 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = floor_div(if year >= 0 { year } else { year - 399 }, 400);
    let year_of_era = year - era * 400;
    let day_of_year = floor_div(153 * (month + if month > 2 { -3 } else { 9 }) + 2, 5) + day - 1;
    let day_of_era =
        year_of_era * 365 + floor_div(year_of_era, 4) - floor_div(year_of_era, 100) + day_of_year;
    era * 146097 + day_of_era - 719468
}

fn fields_are_valid(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> bool {
    if !(1..=12).contains(&month) {
        return false;
    }
    if !(1..=month_length(year, month)).contains(&day) {
        return false;
    }
    (0..=23).contains(&hour) && (0..=59).contains(&minute) && (0..=60).contains(&second)
}

fn digits_at(bytes: &[u8], start: usize, len: usize) -> Option<i64> {
    if start + len > bytes.len() {
        return None;
    }
    let mut value: i64 = 0;
    for &b in &bytes[start..start + len] {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (b - b'0') as i64;
    }
    Some(value)
}

/// Parse the ISO form `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
fn parse_iso(text: &str) -> Option<(i64, i64, i64, i64, i64, i64)> {
    let b = text.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year = digits_at(b, 0, 4)?;
    let month = digits_at(b, 5, 2)?;
    let day = digits_at(b, 8, 2)?;
    let hour = digits_at(b, 11, 2)?;
    let minute = digits_at(b, 14, 2)?;
    let second = digits_at(b, 17, 2)?;
    // after the seconds: either "Z" or ".<digits>Z"
    let mut i = 19usize;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    if i + 1 != b.len() || b[i] != b'Z' {
        return None;
    }
    Some((year, month, day, hour, minute, second))
}

/// Parse the IMF-fixdate form `Day, DD Mon YYYY HH:MM:SS GMT`.
fn parse_http_date(text: &str) -> Option<(String, i64, String, i64, i64, i64, i64)> {
    let b = text.as_bytes();
    if b.len() != 29 {
        return None;
    }
    if b[3] != b','
        || b[4] != b' '
        || b[7] != b' '
        || b[11] != b' '
        || b[16] != b' '
        || b[19] != b':'
        || b[22] != b':'
        || &text[25..29] != " GMT"
    {
        return None;
    }
    let weekday = &text[0..3];
    if !WEEKDAYS.contains(&weekday) {
        return None;
    }
    let day = digits_at(b, 5, 2)?;
    let month_name = &text[8..11];
    if !MONTHS.contains(&month_name) {
        return None;
    }
    let year = digits_at(b, 12, 4)?;
    let hour = digits_at(b, 17, 2)?;
    let minute = digits_at(b, 20, 2)?;
    let second = digits_at(b, 23, 2)?;
    Some((
        weekday.to_string(),
        day,
        month_name.to_string(),
        year,
        hour,
        minute,
        second,
    ))
}

/// `parse_time(value, field)` -> `(form, timestamp)`.
pub fn parse_time(value: Option<&JsonValue>) -> Result<(&'static str, i64), OrganError> {
    let raw = match value {
        Some(v) => v,
        None => return Err(invalid_time_format(&JsonValue::Null)),
    };
    let text = match raw.as_str() {
        Some(s) => s,
        None => return Err(invalid_time_format(raw)),
    };
    if let Some((year, month, day, hour, minute, second)) = parse_iso(text) {
        if !fields_are_valid(year, month, day, hour, minute, second) {
            return Err(invalid_time_format(raw));
        }
        let days = days_from_civil(year, month, day);
        return Ok((
            ISO_FORM,
            days * 86400 + hour * 3600 + minute * 60 + second.min(59),
        ));
    }
    if let Some((weekday, day, month_name, year, hour, minute, second)) = parse_http_date(text) {
        let month = (MONTHS.iter().position(|m| *m == month_name).unwrap() + 1) as i64;
        if !fields_are_valid(year, month, day, hour, minute, second) {
            return Err(invalid_time_format(raw));
        }
        let days = days_from_civil(year, month, day);
        let epoch = days * 86400 + hour * 3600 + minute * 60 + second.min(59);
        if WEEKDAY_NAMES[py_mod(days, 7) as usize] != weekday {
            return Err(invalid_time_format(raw));
        }
        return Ok((HTTP_DATE_FORM, epoch));
    }
    Err(invalid_time_format(raw))
}
