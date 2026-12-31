//! The five HTTP-semantics judgements, ported 1:1 from the legacy Python
//! `judgement/` modules (`cache`, `conditional`, `cors`, `fetch_sim`, `vary`).
//!
//! Every finding sentence comes from the catalogue (= shipped basis); these
//! functions only pick rules and fill parameters.  No clock, no I/O: `now`,
//! `stored_at` and every date are arguments.

use super::normalise::*;
use super::{Catalogue, Finding, PVal};
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use std::collections::HashMap;

// ------------------------------------------------------------------ findings

/// Dedupe by `(code, detail)` (last wins) then sort -- `_sorted_findings` in
/// cache / conditional / cors / vary.
pub fn sorted_findings(findings: Vec<Finding>) -> JsonValue {
    let mut unique: Vec<Finding> = Vec::new();
    for finding in findings {
        match unique
            .iter()
            .position(|u| u.code == finding.code && u.detail == finding.detail)
        {
            Some(pos) => unique[pos] = finding,
            None => unique.push(finding),
        }
    }
    unique.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.detail.cmp(&b.detail)));
    JsonValue::arr(unique.into_iter().map(|f| f.json).collect())
}

/// Sort only (no dedupe) -- fetch_sim's `_sorted_findings`.
fn sorted_findings_plain(findings: Vec<Finding>) -> JsonValue {
    let mut items = findings;
    items.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.detail.cmp(&b.detail)));
    JsonValue::arr(items.into_iter().map(|f| f.json).collect())
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::obj(pairs)
}

// ================================================================== cache_evaluate

#[derive(Clone)]
enum DirVal {
    True,
    Str(String),
}

impl DirVal {
    fn pval(&self) -> PVal {
        match self {
            DirVal::True => PVal::B(true),
            DirVal::Str(s) => PVal::S(s.clone()),
        }
    }
}

/// Split Cache-Control values on commas that are outside a quoted string.
fn split_directives(values: &[String]) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    for value in values {
        let mut current = String::new();
        let mut quoted = false;
        let mut escaped = false;
        for ch in value.chars() {
            if escaped {
                current.push(ch);
                escaped = false;
            } else if ch == '\\' && quoted {
                current.push(ch);
                escaped = true;
            } else if ch == '"' {
                quoted = !quoted;
                current.push(ch);
            } else if ch == ',' && !quoted {
                pieces.push(std::mem::take(&mut current));
            } else {
                current.push(ch);
            }
        }
        pieces.push(current);
    }
    pieces
        .into_iter()
        .map(|piece| strip_ows(&piece).to_string())
        .filter(|piece| !piece.is_empty())
        .collect()
}

/// `parse_directives(headers)` -> `{lowercase_directive: first_argument_or_True}`.
fn parse_directives(headers: &Headers) -> HashMap<String, DirVal> {
    let mut directives: HashMap<String, DirVal> = HashMap::new();
    let empty: Vec<String> = Vec::new();
    let values = headers.get("cache-control").unwrap_or(&empty);
    for piece in split_directives(values) {
        let (name, separator, argument) = match piece.find('=') {
            Some(pos) => (&piece[..pos], true, &piece[pos + 1..]),
            None => (piece.as_str(), false, ""),
        };
        let key = strip_ows(name).to_lowercase();
        if key.is_empty() {
            continue;
        }
        if separator {
            let mut value = strip_ows(argument).to_string();
            let chars: Vec<char> = value.chars().collect();
            if chars.len() >= 2 && chars[0] == '"' && chars[chars.len() - 1] == '"' {
                value = chars[1..chars.len() - 1].iter().collect();
            }
            directives.entry(key).or_insert(DirVal::Str(value));
        } else {
            directives.entry(key).or_insert(DirVal::True);
        }
    }
    directives
}

/// `_delta_seconds(raw)`: non-negative int text or `None`.
fn delta_seconds_text(text: &str) -> Option<i64> {
    let trimmed = strip_ows(text);
    if !is_digits(trimmed) {
        return None;
    }
    trimmed.parse::<i64>().ok()
}

fn delta_seconds_dir(raw: &DirVal) -> Option<i64> {
    match raw {
        DirVal::True => None,
        DirVal::Str(s) => delta_seconds_text(s),
    }
}

fn delta_seconds_json(raw: &JsonValue) -> Option<i64> {
    if matches!(raw, JsonValue::Bool(true)) {
        return None;
    }
    let text = py_str(raw);
    delta_seconds_text(&text)
}

#[allow(clippy::too_many_arguments)]
fn freshness_lifetime(
    headers: &Headers,
    directives: &HashMap<String, DirVal>,
    date_value: i64,
    date_raw: Option<&str>,
    stored_at_raw: Option<&JsonValue>,
    findings: &mut Vec<Finding>,
    catalog: &Catalogue,
) -> Result<i64, OrganError> {
    let mut from_sharing: Option<i64> = None;
    if let Some(raw) = directives.get("s-maxage") {
        from_sharing = delta_seconds_dir(raw);
        match from_sharing {
            None => {
                findings.push(catalog.finding("CACHE_INVALID_MAX_AGE", &[("max_age", raw.pval())])?)
            }
            Some(0) => findings.push(catalog.finding("CACHE_MAX_AGE_ZERO", &[])?),
            _ => {}
        }
    }
    if let Some(value) = from_sharing {
        return Ok(value);
    }

    let mut from_private: Option<i64> = None;
    if let Some(raw) = directives.get("max-age") {
        from_private = delta_seconds_dir(raw);
        match from_private {
            None => {
                findings.push(catalog.finding("CACHE_INVALID_MAX_AGE", &[("max_age", raw.pval())])?)
            }
            Some(0) => findings.push(catalog.finding("CACHE_MAX_AGE_ZERO", &[])?),
            _ => {}
        }
    }
    if let Some(value) = from_private {
        return Ok(value);
    }

    if let Some(expires_raw) = first_value(headers, "expires") {
        let (_, expires_value) = parse_time(Some(&JsonValue::str(expires_raw.clone())))?;
        let remaining = expires_value - date_value;
        if remaining <= 0 {
            let date_param = match date_raw {
                Some(d) => d.to_string(),
                None => match stored_at_raw {
                    Some(v) => py_str(v),
                    None => "None".to_string(),
                },
            };
            findings.push(catalog.finding(
                "CACHE_EXPIRES_IN_PAST",
                &[
                    ("expires", PVal::S(expires_raw)),
                    ("date", PVal::S(date_param)),
                ],
            )?);
            return Ok(0);
        }
        return Ok(remaining);
    }

    let heuristic = match first_value(headers, "last-modified") {
        None => 0i64,
        Some(last_modified_raw) => {
            let (_, last_modified) = parse_time(Some(&JsonValue::str(last_modified_raw.clone())))?;
            floor_div(date_value - last_modified, 10).clamp(0, 86400)
        }
    };
    findings.push(catalog.finding(
        "CACHE_HEURISTIC_FRESHNESS",
        &[("freshness_lifetime", PVal::I(heuristic))],
    )?);
    Ok(heuristic)
}

pub fn evaluate_cache(arguments: &JsonValue, catalog: &Catalogue) -> Result<JsonValue, OrganError> {
    let response_headers = normalise_headers(arguments.get("response_headers"))?;
    normalise_headers(arguments.get("request_headers"))?;

    let stored = match arguments.get("stored") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(invalid_input(
                "stored must be an object with stored_at, age, headers",
            ))
        }
    };
    if stored.get("stored_at").is_none() {
        return Err(invalid_input("stored_at is required"));
    }
    let (_, response_time) = parse_time(stored.get("stored_at"))?;
    normalise_headers(stored.get("headers"))?;

    if arguments.get("now").is_none() {
        return Err(invalid_input(
            "now is required; the cache never reads a clock",
        ));
    }
    let (_, now) = parse_time(arguments.get("now"))?;

    let directives = parse_directives(&response_headers);
    let mut findings: Vec<Finding> = Vec::new();

    if directives.contains_key("no-store") {
        findings.push(catalog.finding("CACHE_NO_STORE", &[])?);
        return Ok(obj(vec![
            ("action", JsonValue::str("miss")),
            ("current_age", JsonValue::Int(0)),
            ("freshness_lifetime", JsonValue::Int(0)),
            ("is_fresh", JsonValue::Bool(false)),
            (
                "must_revalidate",
                JsonValue::Bool(directives.contains_key("must-revalidate")),
            ),
            ("stale_while_revalidate_window", JsonValue::Int(0)),
            ("reasons", sorted_findings(findings)),
        ]));
    }

    let date_raw = first_value(&response_headers, "date");
    let date_value = match &date_raw {
        None => response_time,
        Some(raw) => parse_time(Some(&JsonValue::str(raw.clone())))?.1,
    };

    let mut apparent_age = response_time - date_value;
    if apparent_age < 0 {
        apparent_age = 0;
    }

    let age_raw: Option<JsonValue> = match stored.get("age") {
        Some(v) if !v.is_null() => Some(v.clone()),
        _ => first_value(&response_headers, "age").map(JsonValue::str),
    };
    let age_value: i64 = match &age_raw {
        None => 0,
        Some(raw) => match delta_seconds_json(raw) {
            Some(value) => value,
            None => {
                findings
                    .push(catalog.finding("CACHE_INVALID_AGE", &[("age", PVal::J(raw.clone()))])?);
                0
            }
        },
    };

    let corrected_initial_age = if apparent_age > age_value {
        apparent_age
    } else {
        age_value
    };
    let resident_time = now - response_time;
    let current_age = corrected_initial_age + resident_time;

    let lifetime = freshness_lifetime(
        &response_headers,
        &directives,
        date_value,
        date_raw.as_deref(),
        stored.get("stored_at"),
        &mut findings,
        catalog,
    )?;

    let is_fresh = current_age < lifetime;
    let must_revalidate = directives.contains_key("must-revalidate");
    let swr_window: i64 = match directives.get("stale-while-revalidate") {
        Some(raw) => delta_seconds_dir(raw).unwrap_or(0),
        None => 0,
    };

    let action: &'static str;
    if directives.contains_key("no-cache") {
        action = "revalidate";
        findings.push(catalog.finding("CACHE_NO_CACHE", &[])?);
    } else if is_fresh {
        action = "serve";
    } else if must_revalidate {
        action = "revalidate";
        findings.push(catalog.finding("CACHE_MUST_REVALIDATE_STALE", &[])?);
    } else if swr_window > 0 && current_age - lifetime <= swr_window {
        action = "serve";
        findings.push(catalog.finding(
            "CACHE_STALE_WHILE_REVALIDATE",
            &[("window", PVal::I(swr_window))],
        )?);
    } else {
        action = "revalidate";
        findings.push(catalog.finding(
            "CACHE_AGE_EXCEEDS_LIFETIME",
            &[
                ("current_age", PVal::I(current_age)),
                ("freshness_lifetime", PVal::I(lifetime)),
            ],
        )?);
    }

    Ok(obj(vec![
        ("action", JsonValue::str(action)),
        ("current_age", JsonValue::Int(current_age)),
        ("freshness_lifetime", JsonValue::Int(lifetime)),
        ("is_fresh", JsonValue::Bool(is_fresh)),
        ("must_revalidate", JsonValue::Bool(must_revalidate)),
        ("stale_while_revalidate_window", JsonValue::Int(swr_window)),
        ("reasons", sorted_findings(findings)),
    ]))
}

// ================================================================== conditional_evaluate

const RULE_NONE: &str = "none";
const RULE_IF_MATCH: &str = "if_match";
const RULE_IF_UNMODIFIED_SINCE: &str = "if_unmodified_since";
const RULE_IF_NONE_MATCH: &str = "if_none_match";
const RULE_IF_MODIFIED_SINCE: &str = "if_modified_since";
const SAFE_METHODS: [&str; 2] = ["GET", "HEAD"];
const IF_MATCH: &str = "if-match";
const IF_UNMODIFIED_SINCE: &str = "if-unmodified-since";
const IF_NONE_MATCH: &str = "if-none-match";
const IF_MODIFIED_SINCE: &str = "if-modified-since";

const NOT_A_TAG: &str = "entity tag must be a quoted opaque-tag";
const NOT_AN_UPPERCASE_WEAK_MARKER: &str = "weak prefix must be exactly W/ (uppercase)";

#[derive(Clone)]
struct EntityTag {
    weak: bool,
    tag: String,
}

/// `parse_entity_tag(raw)` (RFC 9110 §8.8.3).
fn parse_entity_tag(raw: &str) -> Result<EntityTag, OrganError> {
    let mut text = strip_ows(raw);
    let mut weak = false;
    if text.starts_with("w/") || text.starts_with("W/") {
        if !text.starts_with("W/") {
            return Err(invalid_header_value(NOT_AN_UPPERCASE_WEAK_MARKER));
        }
        weak = true;
        text = &text[2..];
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 2
        || chars[0] != '"'
        || chars[chars.len() - 1] != '"'
        || chars[1..chars.len() - 1].contains(&'"')
    {
        return Err(invalid_header_value(NOT_A_TAG));
    }
    Ok(EntityTag {
        weak,
        tag: text.to_string(),
    })
}

/// `parse_condition_value(raw)` -> `(is_wildcard, tags)`.
fn parse_condition_value(raw: &str) -> Result<(bool, Vec<EntityTag>), OrganError> {
    let text = strip_ows(raw);
    if text == "*" {
        return Ok((true, Vec::new()));
    }
    let mut tags = Vec::new();
    for piece in text.split(',') {
        let piece = strip_ows(piece);
        if piece.is_empty() {
            continue;
        }
        tags.push(parse_entity_tag(piece)?);
    }
    Ok((false, tags))
}

fn strong_compare(left: &EntityTag, right: &EntityTag) -> bool {
    !left.weak && !right.weak && left.tag == right.tag
}

fn weak_compare(left: &EntityTag, right: &EntityTag) -> bool {
    left.tag == right.tag
}

fn read_resource(arguments: &JsonValue) -> Result<(Option<EntityTag>, Option<i64>), OrganError> {
    let resource = match arguments.get("resource") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(invalid_input(
                "resource must be an object with etag and last_modified",
            ))
        }
    };
    let mut etag: Option<EntityTag> = None;
    if let Some(raw_etag) = resource.get("etag") {
        if !raw_etag.is_null() {
            match raw_etag.as_str() {
                Some(s) => etag = Some(parse_entity_tag(s)?),
                None => return Err(invalid_input("etag must be a string or null")),
            }
        }
    }
    let mut modified: Option<i64> = None;
    if let Some(raw_modified) = resource.get("last_modified") {
        if !raw_modified.is_null() {
            modified = Some(parse_time(Some(raw_modified))?.1);
        }
    }
    Ok((etag, modified))
}

fn header_date(
    raw: &str,
    header: &str,
    findings: &mut Vec<Finding>,
    catalog: &Catalogue,
) -> Result<Option<i64>, OrganError> {
    match parse_time(Some(&JsonValue::str(raw.to_string()))) {
        Ok((_, value)) => Ok(Some(value)),
        Err(_) => {
            findings.push(catalog.finding(
                "COND_IGNORED_INVALID_DATE",
                &[("header", PVal::S(header.to_string()))],
            )?);
            Ok(None)
        }
    }
}

fn if_match_holds(wildcard: bool, tags: &[EntityTag], etag: &Option<EntityTag>) -> bool {
    let etag = match etag {
        Some(e) => e,
        None => return false,
    };
    if wildcard {
        return true;
    }
    tags.iter().any(|tag| strong_compare(tag, etag))
}

fn if_none_match_holds(wildcard: bool, tags: &[EntityTag], etag: &Option<EntityTag>) -> bool {
    let etag = match etag {
        Some(e) => e,
        None => return false,
    };
    if wildcard {
        return true;
    }
    tags.iter().any(|tag| weak_compare(tag, etag))
}

fn cond_result(rule: &str, status: i64, findings: Vec<Finding>, weak_used: bool) -> JsonValue {
    obj(vec![
        ("explain", sorted_findings(findings)),
        ("rule_applied", JsonValue::str(rule)),
        ("status", JsonValue::Int(status)),
        ("weak_comparison_used", JsonValue::Bool(weak_used)),
    ])
}

pub fn evaluate_conditional(
    arguments: &JsonValue,
    catalog: &Catalogue,
) -> Result<JsonValue, OrganError> {
    let method = normalise_method(arguments.get("method"))?;
    if arguments.get("request_headers").is_none() {
        return Err(invalid_input("request_headers is required"));
    }
    let headers = normalise_headers(arguments.get("request_headers"))?;
    let (etag, modified) = read_resource(arguments)?;
    let mut findings: Vec<Finding> = Vec::new();

    if let Some(if_match) = first_value(&headers, IF_MATCH) {
        let (wildcard, tags) = parse_condition_value(&if_match)?;
        if !if_match_holds(wildcard, &tags, &etag) {
            findings.push(catalog.finding("COND_IF_MATCH_FAILED", &[])?);
            return Ok(cond_result(RULE_IF_MATCH, 412, findings, false));
        }
        return Ok(cond_result(RULE_IF_MATCH, 200, findings, false));
    }

    if let Some(if_unmodified) = first_value(&headers, IF_UNMODIFIED_SINCE) {
        if let Some(limit) =
            header_date(&if_unmodified, IF_UNMODIFIED_SINCE, &mut findings, catalog)?
        {
            if let Some(modified) = modified {
                if modified > limit {
                    findings.push(catalog.finding(
                        "COND_IF_UNMODIFIED_SINCE_FAILED",
                        &[("date", PVal::S(if_unmodified))],
                    )?);
                    return Ok(cond_result(RULE_IF_UNMODIFIED_SINCE, 412, findings, false));
                }
            }
            return Ok(cond_result(RULE_IF_UNMODIFIED_SINCE, 200, findings, false));
        }
    }

    if let Some(if_none_match) = first_value(&headers, IF_NONE_MATCH) {
        let (wildcard, tags) = parse_condition_value(&if_none_match)?;
        findings.push(catalog.finding("COND_WEAK_COMPARISON_USED", &[])?);
        if if_none_match_holds(wildcard, &tags, &etag) {
            findings.push(catalog.finding("COND_IF_NONE_MATCH_MATCHED", &[])?);
            let status = if SAFE_METHODS.contains(&method.as_str()) {
                304
            } else {
                412
            };
            return Ok(cond_result(RULE_IF_NONE_MATCH, status, findings, true));
        }
        return Ok(cond_result(RULE_IF_NONE_MATCH, 200, findings, true));
    }

    if let Some(if_modified) = first_value(&headers, IF_MODIFIED_SINCE) {
        if SAFE_METHODS.contains(&method.as_str()) {
            if let Some(limit) =
                header_date(&if_modified, IF_MODIFIED_SINCE, &mut findings, catalog)?
            {
                if let Some(modified) = modified {
                    if modified <= limit {
                        findings.push(catalog.finding(
                            "COND_IF_MODIFIED_SINCE_NOT_MODIFIED",
                            &[("date", PVal::S(if_modified))],
                        )?);
                        return Ok(cond_result(RULE_IF_MODIFIED_SINCE, 304, findings, false));
                    }
                }
                return Ok(cond_result(RULE_IF_MODIFIED_SINCE, 200, findings, false));
            }
        }
    }

    Ok(cond_result(RULE_NONE, 200, findings, false))
}

// ================================================================== cors_evaluate

const SAFELISTED_METHODS: [&str; 3] = ["GET", "HEAD", "POST"];
const SAFELISTED_HEADERS: [&str; 5] = [
    "accept",
    "accept-language",
    "content-language",
    "content-type",
    "range",
];
const SAFELISTED_CONTENT_TYPES: [&str; 3] = [
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];
const ALLOW_ORIGIN: &str = "access-control-allow-origin";
const ALLOW_CREDENTIALS: &str = "access-control-allow-credentials";
const ALLOW_METHODS: &str = "access-control-allow-methods";
const ALLOW_HEADERS: &str = "access-control-allow-headers";

/// A CORS-unsafe request-header byte (Fetch): everything below SPACE except
/// HTAB, plus the separators that make a value ambiguous.
fn is_unsafe_byte(cp: u32) -> bool {
    (cp < 0x20 && cp != 0x09)
        || matches!(
            cp,
            0x22 | 0x28
                | 0x29
                | 0x3A
                | 0x3C
                | 0x3E
                | 0x3F
                | 0x40
                | 0x5B
                | 0x5C
                | 0x5D
                | 0x7B
                | 0x7D
                | 0x7F
        )
}

fn has_unsafe_byte(value: &str) -> bool {
    value.chars().any(|c| is_unsafe_byte(c as u32))
}

/// The byte range a (language) value may use: alphanumerics plus `*,-.;= SPACE`.
fn is_language_byte(cp: u32) -> bool {
    matches!(cp, 0x30..=0x39 | 0x41..=0x5B | 0x61..=0x7B | 0x20 | 0x2A | 0x2C | 0x2D | 0x2E | 0x3B | 0x3D)
}

/// `bytes=N-M` with a single range and N <= M.
fn is_simple_range(value: &str) -> bool {
    let text = strip_ows(value);
    let lowered = text.to_lowercase();
    if !lowered.starts_with("bytes=") {
        return false;
    }
    let specification: String = text.chars().skip("bytes=".len()).collect();
    if specification.contains(',') {
        return false;
    }
    let (first, dash, last) = match specification.find('-') {
        Some(pos) => (&specification[..pos], true, &specification[pos + 1..]),
        None => (specification.as_str(), false, ""),
    };
    if !dash || !is_digits(first) || !is_digits(last) {
        return false;
    }
    let first: i128 = first.parse().unwrap_or(i128::MAX);
    let last: i128 = last.parse().unwrap_or(i128::MAX);
    first <= last
}

fn value_is_safelisted(name: &str, value: &str) -> bool {
    match name {
        "accept" => !has_unsafe_byte(value),
        "accept-language" | "content-language" => value.chars().all(|c| is_language_byte(c as u32)),
        "content-type" => {
            if has_unsafe_byte(value) {
                return false;
            }
            let essence = value
                .split(';')
                .next()
                .unwrap_or("")
                .trim_matches(|c| c == ' ' || c == '\t')
                .to_lowercase();
            SAFELISTED_CONTENT_TYPES.contains(&essence.as_str())
        }
        "range" => is_simple_range(value),
        _ => false,
    }
}

/// Names that force a preflight, ASCII-sorted.
pub fn unsafe_request_headers(headers: &Headers) -> Vec<String> {
    let mut names: Vec<&String> = headers.keys().collect();
    names.sort();
    let mut unsafe_names: Vec<String> = Vec::new();
    for name in names {
        if name == "authorization" {
            unsafe_names.push(name.clone());
            continue;
        }
        if SAFELISTED_HEADERS.contains(&name.as_str())
            && headers[name]
                .iter()
                .all(|value| value_is_safelisted(name, value))
        {
            continue;
        }
        unsafe_names.push(name.clone());
    }
    unsafe_names
}

pub fn needs_preflight(method: &str, headers: &Headers) -> bool {
    !SAFELISTED_METHODS.contains(&method) || !unsafe_request_headers(headers).is_empty()
}

fn method_is_allowed(declared: &[String], method: &str, credentials: &str) -> bool {
    if declared.iter().any(|d| d == method) || SAFELISTED_METHODS.contains(&method) {
        return true;
    }
    declared.iter().any(|d| d == "*") && credentials != "include"
}

fn header_is_allowed(declared: &[String], name: &str, credentials: &str) -> bool {
    if declared.iter().any(|item| item.to_lowercase() == name) {
        return true;
    }
    if name == "authorization" {
        return false;
    }
    if credentials == "include" {
        return false;
    }
    declared.iter().any(|d| d == "*")
}

/// Ordered map with Python dict semantics (first insertion position kept).
fn rec_set(recommended: &mut Vec<(String, String)>, key: &str, value: String) {
    match recommended.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value,
        None => recommended.push((key.to_string(), value)),
    }
}

fn credentials_arg(arguments: &JsonValue) -> Result<String, OrganError> {
    match arguments.get("credentials") {
        None => Ok("omit".to_string()),
        Some(JsonValue::Str(s)) if s == "omit" || s == "include" => Ok(s.clone()),
        _ => Err(invalid_input("credentials must be omit or include")),
    }
}

pub fn evaluate_cors(arguments: &JsonValue, catalog: &Catalogue) -> Result<JsonValue, OrganError> {
    let method = normalise_method(arguments.get("method"))?;
    if arguments.get("url").is_none() {
        return Err(invalid_input("url is required"));
    }
    let target = serialise_origin(arguments.get("url"))?;
    let origin = origin_key(arguments.get("origin"))?;
    let credentials = credentials_arg(arguments)?;
    let request_headers = normalise_headers(arguments.get("request_headers"))?;

    let response = match arguments.get("response") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(invalid_input(
                "response must be an object with status and headers",
            ))
        }
    };
    match response.get("status") {
        Some(JsonValue::Int(_)) => {}
        _ => return Err(invalid_input("status must be an integer")),
    }
    let response_headers = normalise_headers(response.get("headers"))?;

    let is_preflight = match arguments.get("is_preflight") {
        Some(JsonValue::Bool(b)) => *b,
        _ => return Err(invalid_input("is_preflight must be a boolean")),
    };

    let mut findings: Vec<Finding> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut recommended: Vec<(String, String)> = Vec::new();
    let mut wildcard_with_credentials = false;
    let mut allow_credentials_null_origin = false;

    let same_origin = match &origin {
        None => true,
        Some(o) => *o == target,
    };
    let allow_origin = first_value(&response_headers, ALLOW_ORIGIN);
    let credentials_true =
        first_value(&response_headers, ALLOW_CREDENTIALS).as_deref() == Some("true");

    if origin.as_deref() == Some(NULL_ORIGIN) {
        findings.push(catalog.finding("CORS_NULL_ORIGIN", &[])?);
        allow_credentials_null_origin = credentials_true;
    }

    if let Some(origin_value) = &origin {
        if !same_origin {
            let origin_param = PVal::S(origin_value.clone());
            if !is_preflight {
                if needs_preflight(&method, &request_headers) {
                    findings.push(catalog.finding(
                        "CORS_PREFLIGHT_REQUIRED",
                        &[("method", PVal::S(method.clone()))],
                    )?);
                }

                match &allow_origin {
                    None => {
                        findings.push(
                            catalog.finding(
                                "CORS_MISSING_ALLOW_ORIGIN",
                                &[("origin", origin_param)],
                            )?,
                        );
                        missing.push(ALLOW_ORIGIN.to_string());
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    Some(ao) if ao == "*" && credentials == "include" => {
                        findings.push(catalog.finding("CORS_WILDCARD_WITH_CREDENTIALS", &[])?);
                        wildcard_with_credentials = true;
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    Some(ao) if ao != origin_value => {
                        findings.push(catalog.finding(
                            "CORS_ORIGIN_MISMATCH",
                            &[
                                ("allow_origin", PVal::S(ao.clone())),
                                ("origin", origin_param),
                            ],
                        )?);
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    _ => {}
                }
            } else {
                match &allow_origin {
                    None => {
                        findings.push(catalog.finding(
                            "CORS_MISSING_ALLOW_ORIGIN",
                            &[("origin", origin_param.clone())],
                        )?);
                        missing.push(ALLOW_ORIGIN.to_string());
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    Some(ao) if ao == "*" && credentials == "include" => {
                        findings.push(catalog.finding("CORS_WILDCARD_WITH_CREDENTIALS", &[])?);
                        wildcard_with_credentials = true;
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    Some(ao) if ao != origin_value => {
                        findings.push(catalog.finding(
                            "CORS_ORIGIN_MISMATCH",
                            &[
                                ("allow_origin", PVal::S(ao.clone())),
                                ("origin", origin_param.clone()),
                            ],
                        )?);
                        rec_set(&mut recommended, ALLOW_ORIGIN, origin_value.clone());
                    }
                    _ => {}
                }

                let empty: Vec<String> = Vec::new();
                let declared_methods: Vec<String> =
                    split_comma_list(response_headers.get(ALLOW_METHODS).unwrap_or(&empty))
                        .into_iter()
                        .map(|piece| piece.to_uppercase())
                        .collect();
                if !response_headers.contains_key(ALLOW_METHODS) {
                    findings.push(catalog.finding(
                        "CORS_MISSING_ALLOW_METHODS",
                        &[("method", PVal::S(method.clone()))],
                    )?);
                    missing.push(ALLOW_METHODS.to_string());
                    rec_set(&mut recommended, ALLOW_METHODS, method.clone());
                } else if !method_is_allowed(&declared_methods, &method, &credentials) {
                    findings.push(catalog.finding(
                        "CORS_MISSING_ALLOW_METHODS",
                        &[("method", PVal::S(method.clone()))],
                    )?);
                    rec_set(&mut recommended, ALLOW_METHODS, method.clone());
                }

                let unsafe_headers = unsafe_request_headers(&request_headers);
                let declared_headers =
                    split_comma_list(response_headers.get(ALLOW_HEADERS).unwrap_or(&empty));
                let mut sorted_unsafe = unsafe_headers.clone();
                sorted_unsafe.sort();
                if !unsafe_headers.is_empty() && !response_headers.contains_key(ALLOW_HEADERS) {
                    findings.push(catalog.finding(
                        "CORS_MISSING_ALLOW_HEADERS",
                        &[("header", PVal::S(unsafe_headers[0].clone()))],
                    )?);
                    missing.push(ALLOW_HEADERS.to_string());
                    rec_set(&mut recommended, ALLOW_HEADERS, sorted_unsafe.join(", "));
                } else {
                    for name in &unsafe_headers {
                        if !header_is_allowed(&declared_headers, name, &credentials) {
                            findings.push(catalog.finding(
                                "CORS_DISALLOWED_HEADER_NOT_EXPOSED",
                                &[("header", PVal::S(name.clone()))],
                            )?);
                            rec_set(&mut recommended, ALLOW_HEADERS, sorted_unsafe.join(", "));
                        }
                    }
                }
            }

            if credentials == "include" && !credentials_true {
                findings.push(catalog.finding("CORS_MISSING_ALLOW_CREDENTIALS", &[])?);
                rec_set(&mut recommended, ALLOW_CREDENTIALS, "true".to_string());
            }
        }
    }

    let decisive = findings.iter().any(|finding| {
        catalog
            .severity(&finding.code)
            .map(|s| s == "decisive")
            .unwrap_or(false)
    });
    let notes = obj(vec![
        (
            "wildcard_with_credentials",
            JsonValue::Bool(wildcard_with_credentials),
        ),
        (
            "allow_credentials_null_origin",
            JsonValue::Bool(allow_credentials_null_origin),
        ),
        ("max_age_capped_by_client", JsonValue::Bool(false)),
    ]);
    Ok(obj(vec![
        (
            "decision",
            JsonValue::str(if decisive { "block" } else { "allow" }),
        ),
        ("violations", sorted_findings(findings)),
        (
            "missing_headers",
            JsonValue::arr(
                header_name_list(&missing)
                    .into_iter()
                    .map(JsonValue::str)
                    .collect(),
            ),
        ),
        (
            "recommended_headers",
            JsonValue::obj_owned(
                recommended
                    .into_iter()
                    .map(|(k, v)| (k, JsonValue::str(v)))
                    .collect(),
            ),
        ),
        ("notes", notes),
    ]))
}

// ================================================================== vary_match

const NOT_A_VARY_VALUE: &str = "vary must be a string or an array of strings";

#[derive(Clone, Copy)]
pub struct Policy {
    pub case_sensitive: bool,
    pub fold_whitespace: bool,
    pub sort_comma_segments: bool,
    pub trim: bool,
}

/// `_members(vary)` -> `(members_sorted, first_repeat)`.
fn vary_members(vary: Option<&JsonValue>) -> Result<(Vec<String>, Option<String>), OrganError> {
    let values: Vec<String> = match vary {
        None | Some(JsonValue::Null) => return Ok((Vec::new(), None)),
        Some(JsonValue::Str(s)) => vec![s.clone()],
        Some(JsonValue::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(s) => values.push(s.to_string()),
                    None => return Err(invalid_input(NOT_A_VARY_VALUE)),
                }
            }
            values
        }
        Some(_) => return Err(invalid_input(NOT_A_VARY_VALUE)),
    };

    let mut seen: Vec<String> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    let mut repeat: Option<String> = None;
    for value in values {
        for piece in value.split(',') {
            let member = strip_ows(piece).to_lowercase();
            if member.is_empty() {
                continue;
            }
            if seen.contains(&member) {
                if repeat.is_none() {
                    repeat = Some(member);
                }
                continue;
            }
            seen.push(member.clone());
            order.push(member);
        }
    }
    order.sort();
    Ok((order, repeat))
}

/// Fold runs of optional whitespace (`[ \t]+` -> one space).
fn fold_ows_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if ch == ' ' || ch == '\t' {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(ch);
            in_run = false;
        }
    }
    out
}

/// Apply one row of `vary_normalization` to one header value.
pub fn normalise_vary_value(value: Option<&str>, policy: &Policy) -> String {
    let mut text = match value {
        None => String::new(),
        Some(v) => v.to_string(),
    };
    if policy.trim {
        text = strip_ows(&text).to_string();
    }
    if policy.fold_whitespace {
        text = fold_ows_runs(&text);
    }
    if !policy.case_sensitive {
        text = text.to_lowercase();
    }
    if policy.sort_comma_segments {
        let mut segments: Vec<String> = text
            .split(',')
            .map(|segment| strip_ows(segment).to_string())
            .filter(|segment| !segment.is_empty())
            .collect();
        segments.sort();
        text = segments.join(",");
    }
    text
}

fn vary_outcome(
    matched: bool,
    differing: Vec<String>,
    members: Vec<String>,
    findings: Vec<Finding>,
) -> JsonValue {
    obj(vec![
        (
            "differing_headers",
            JsonValue::arr(differing.into_iter().map(JsonValue::str).collect()),
        ),
        (
            "match",
            JsonValue::str(if matched { "hit" } else { "miss" }),
        ),
        (
            "normalized_vary",
            JsonValue::arr(members.into_iter().map(JsonValue::str).collect()),
        ),
        ("reasons", sorted_findings(findings)),
    ])
}

pub fn evaluate_vary(arguments: &JsonValue, catalog: &Catalogue) -> Result<JsonValue, OrganError> {
    let cached = match arguments.get("cached") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(invalid_input(
                "cached must be an object with vary and request_headers_at_store",
            ))
        }
    };
    let incoming = match arguments.get("incoming") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(invalid_input(
                "incoming must be an object with request_headers",
            ))
        }
    };

    let stored_headers = normalise_headers(cached.get("request_headers_at_store"))?;
    let incoming_headers = normalise_headers(incoming.get("request_headers"))?;
    let (members, repeated) = vary_members(cached.get("vary"))?;
    let mut findings: Vec<Finding> = Vec::new();

    if members.iter().any(|m| m == "*") {
        findings.push(catalog.finding("VARY_STAR_NEVER_MATCHES", &[])?);
        return Ok(vary_outcome(false, Vec::new(), members, findings));
    }

    if let Some(repeated) = &repeated {
        findings.push(catalog.finding(
            "VARY_DUPLICATE_FIELD",
            &[("header", PVal::S(repeated.clone()))],
        )?);
    }

    let mut differing: Vec<String> = Vec::new();
    for member in &members {
        let policy = catalog.vary_policy(member)?;
        let stored = normalise_vary_value(first_value(&stored_headers, member).as_deref(), &policy);
        let incoming_value =
            normalise_vary_value(first_value(&incoming_headers, member).as_deref(), &policy);
        if stored_headers.contains_key(member) != incoming_headers.contains_key(member) {
            findings.push(
                catalog.finding("VARY_FIELD_MISSING", &[("header", PVal::S(member.clone()))])?,
            );
        }
        if stored != incoming_value {
            differing.push(member.clone());
            findings.push(catalog.finding(
                "VARY_FIELD_MISMATCH",
                &[("header", PVal::S(member.clone()))],
            )?);
        }
    }

    let matched = differing.is_empty();
    Ok(vary_outcome(matched, differing, members, findings))
}

// ================================================================== cors_simulate_fetch

const FINAL_CORS: &str = "cors";
const FINAL_NO_CORS: &str = "opaque";
const FINAL_SAME_ORIGIN: &str = "basic";
const ALLOW_MAX_AGE: &str = "access-control-max-age";
const EXPOSE_HEADERS: &str = "access-control-expose-headers";
const REDIRECT_STATUSES: [i64; 5] = [301, 302, 303, 307, 308];

struct Redirect {
    url: String,
    status: i64,
    headers: Headers,
}

struct Request {
    method: String,
    start: String,
    origin: Option<String>,
    credentials: String,
    request_headers: Headers,
    mode: String,
    response: JsonValue,
    is_preflight: bool,
    redirects: Vec<Redirect>,
}

fn read_redirects(redirects: Option<&JsonValue>) -> Result<Vec<Redirect>, OrganError> {
    let items: &[JsonValue] = match redirects {
        None => &[],
        Some(v) => match v.as_array() {
            Some(items) => items,
            None => return Err(invalid_input("redirects must be an array")),
        },
    };
    let mut hops: Vec<Redirect> = Vec::with_capacity(items.len());
    for (index, redirect) in items.iter().enumerate() {
        if redirect.as_object().is_none() {
            return Err(invalid_input("redirect must be an object"));
        }
        let status = match redirect.get("status") {
            Some(JsonValue::Int(n)) if REDIRECT_STATUSES.contains(n) => *n,
            _ => return Err(invalid_input("status must be a 3xx redirect status")),
        };
        if redirect.get("url").is_none() {
            return Err(invalid_input("url is required"));
        }
        let _ = index;
        hops.push(Redirect {
            url: serialise_origin(redirect.get("url"))?,
            status,
            headers: normalise_headers(redirect.get("headers"))?,
        });
    }
    Ok(hops)
}

fn read_request(arguments: &JsonValue) -> Result<Request, OrganError> {
    let method = normalise_method(arguments.get("method"))?;
    if arguments.get("url").is_none() {
        return Err(invalid_input("url is required"));
    }
    let start = serialise_origin(arguments.get("url"))?;
    let origin = origin_key(arguments.get("origin"))?;
    let credentials = credentials_arg(arguments)?;
    let request_headers = normalise_headers(arguments.get("request_headers"))?;

    let mode = match arguments.get("mode") {
        None => "cors".to_string(),
        Some(JsonValue::Str(s)) if s == "cors" || s == "no-cors" || s == "same-origin" => s.clone(),
        _ => return Err(invalid_input("mode must be cors, no-cors or same-origin")),
    };

    let response = match arguments.get("response") {
        Some(v) if v.as_object().is_some() => v.clone(),
        _ => {
            return Err(invalid_input(
                "response must be an object with status and headers",
            ))
        }
    };
    match response.get("status") {
        Some(JsonValue::Int(_)) => {}
        _ => return Err(invalid_input("status must be an integer")),
    }

    let is_preflight = match arguments.get("is_preflight") {
        None => false,
        Some(JsonValue::Bool(b)) => *b,
        _ => return Err(invalid_input("is_preflight must be a boolean")),
    };

    let redirects = read_redirects(arguments.get("redirects"))?;

    Ok(Request {
        method,
        start,
        origin,
        credentials,
        request_headers,
        mode,
        response,
        is_preflight,
        redirects,
    })
}

/// Run the T1 check for one hop, reusing the single CORS implementation.
fn judge_hop(
    request: &Request,
    catalog: &Catalogue,
    url: &str,
    origin: Option<&str>,
    response_status: i64,
    response_headers: &Headers,
    is_preflight: bool,
) -> Result<(String, JsonValue), OrganError> {
    let arguments = obj(vec![
        ("method", JsonValue::str(request.method.clone())),
        (
            "origin",
            match origin {
                Some(o) => JsonValue::str(o.to_string()),
                None => JsonValue::Null,
            },
        ),
        ("url", JsonValue::str(url.to_string())),
        ("credentials", JsonValue::str(request.credentials.clone())),
        ("request_headers", headers_json(&request.request_headers)),
        (
            "response",
            obj(vec![
                ("status", JsonValue::Int(response_status)),
                ("headers", headers_json(response_headers)),
            ]),
        ),
        ("is_preflight", JsonValue::Bool(is_preflight)),
    ]);
    let result = evaluate_cors(&arguments, catalog)?;
    let decision = result
        .get("decision")
        .and_then(|v| v.as_str())
        .unwrap_or("allow")
        .to_string();
    let violations = result
        .get("violations")
        .cloned()
        .unwrap_or_else(|| JsonValue::arr(Vec::new()));
    Ok((decision, violations))
}

fn max_age(response_headers: &Headers) -> i64 {
    let value = match first_value(response_headers, ALLOW_MAX_AGE) {
        Some(v) => v,
        None => return 0,
    };
    if !is_digits(&value) {
        return 0;
    }
    value.parse::<i64>().unwrap_or(0)
}

/// Which response headers the caller can read, lowercased and sorted.
fn visible_headers(mode: &str, response_headers: &Headers, credentials: &str) -> Vec<String> {
    if mode == "no-cors" {
        return Vec::new();
    }
    let mut names: Vec<String> = response_headers.keys().cloned().collect();
    if mode == "same-origin" {
        return header_name_list(&names);
    }
    let empty: Vec<String> = Vec::new();
    let mut exposed: Vec<String> = Vec::new();
    for value in response_headers.get(EXPOSE_HEADERS).unwrap_or(&empty) {
        for piece in split_comma_list(std::slice::from_ref(value)) {
            let name = piece.to_lowercase();
            if name != "*" || credentials != "include" {
                exposed.push(name);
            }
        }
    }
    names.extend(exposed);
    header_name_list(&names)
}

fn final_type(mode: &str) -> &'static str {
    match mode {
        "cors" => FINAL_CORS,
        "no-cors" => FINAL_NO_CORS,
        _ => FINAL_SAME_ORIGIN,
    }
}

pub fn evaluate_fetch(arguments: &JsonValue, catalog: &Catalogue) -> Result<JsonValue, OrganError> {
    let request = read_request(arguments)?;
    let mode = request.mode.clone();
    let credentials = request.credentials.clone();
    let mut events: Vec<&'static str> = Vec::new();
    let mut hops: Vec<JsonValue> = Vec::new();
    let mut current_origin = request.start.clone();
    let mut current_origin_key = request.origin.clone();
    let mut blocked = false;

    for redirect in &request.redirects {
        let (hop_decision, hop_violations) = if mode == "cors" {
            judge_hop(
                &request,
                catalog,
                &current_origin,
                current_origin_key.as_deref(),
                redirect.status,
                &redirect.headers,
                false,
            )?
        } else {
            ("allow".to_string(), JsonValue::arr(Vec::new()))
        };
        hops.push(obj(vec![
            ("url", JsonValue::str(current_origin.clone())),
            ("status", JsonValue::Int(redirect.status)),
            ("decision", JsonValue::str(hop_decision.clone())),
            ("violations", hop_violations),
        ]));
        if hop_decision == "block" {
            blocked = true;
            break;
        }

        if redirect.url != current_origin {
            if mode == "same-origin" {
                let finding = catalog.finding(
                    "CORS_REDIRECT_NOT_SAME_ORIGIN",
                    &[("target", PVal::S(redirect.url.clone()))],
                )?;
                hops.push(obj(vec![
                    ("url", JsonValue::str(redirect.url.clone())),
                    ("status", JsonValue::Int(redirect.status)),
                    ("decision", JsonValue::str("block")),
                    ("violations", JsonValue::arr(vec![finding.json])),
                ]));
                blocked = true;
                break;
            }
            if mode == "cors" {
                events.push("origin_set_to_null");
                if credentials == "include" {
                    events.push("credentials_dropped");
                }
                current_origin_key = Some(NULL_ORIGIN.to_string());
            }
            current_origin = redirect.url.clone();
        }
    }

    let decision: &'static str;
    let final_headers: Headers;
    if blocked {
        decision = "block";
        final_headers = request
            .redirects
            .last()
            .map(|r| r.headers.clone())
            .unwrap_or_default();
    } else {
        final_headers = normalise_headers(request.response.get("headers"))?;
        let (mut final_violations, final_decision) = if mode == "cors" {
            let status = request
                .response
                .get("status")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let (d, v) = judge_hop(
                &request,
                catalog,
                &current_origin,
                current_origin_key.as_deref(),
                status,
                &final_headers,
                request.is_preflight,
            )?;
            (v, if d == "block" { "block" } else { "allow" })
        } else {
            (JsonValue::arr(Vec::new()), "allow")
        };
        if mode == "no-cors" {
            let mut merged: Vec<Finding> = Vec::new();
            if let Some(items) = final_violations.as_array() {
                for item in items {
                    merged.push(Finding {
                        code: item
                            .get("code")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        detail: item
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        json: item.clone(),
                    });
                }
            }
            merged.push(catalog.finding("CORS_MODE_OPAQUE", &[])?);
            final_violations = sorted_findings_plain(merged);
        }
        decision = final_decision;
        let status = request
            .response
            .get("status")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        hops.push(obj(vec![
            ("url", JsonValue::str(current_origin.clone())),
            ("status", JsonValue::Int(status)),
            ("decision", JsonValue::str(decision)),
            ("violations", final_violations),
        ]));
    }

    let preflight_occurred = request.is_preflight
        || (mode == "cors" && needs_preflight(&request.method, &request.request_headers));
    let origin_part = request
        .origin
        .clone()
        .unwrap_or_else(|| NULL_ORIGIN.to_string());
    let cache_key_input = format!("{}\n{}", origin_part, request.start);
    let hex_prefix = catalog.hex_prefix()?;

    Ok(obj(vec![
        (
            "decision",
            JsonValue::str(if blocked || decision == "block" {
                "block"
            } else {
                "allow"
            }),
        ),
        ("hops", JsonValue::arr(hops)),
        ("final_type", JsonValue::str(final_type(&mode))),
        (
            "visible_headers",
            JsonValue::arr(
                visible_headers(&mode, &final_headers, &credentials)
                    .into_iter()
                    .map(JsonValue::str)
                    .collect(),
            ),
        ),
        ("preflight_occurred", JsonValue::Bool(preflight_occurred)),
        (
            "preflight_cache_key",
            JsonValue::str(sha256_prefix(&cache_key_input, hex_prefix)),
        ),
        ("max_age_effective", JsonValue::Int(max_age(&final_headers))),
        (
            "events",
            JsonValue::arr(events.into_iter().map(JsonValue::str).collect()),
        ),
    ]))
}
