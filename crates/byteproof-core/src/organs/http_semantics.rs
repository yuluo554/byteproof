//! Organ `http-semantics`: HTTP semantics judgement ledger.
//!
//! 1:1 port of `src/byteproof/auditors/http_semantics/` (`api` + `catalogue` +
//! `default_settings` + the `judgement/` layer now in `http_semantics/modes.rs`
//! and `http_semantics/normalise.rs`).
//!
//! Five modes on `subject.mode` (= the legacy MCP tool name; parameters live in
//! `subject.arguments`):
//!
//! * `cache_evaluate`       - RFC 9111 freshness (no clock: `now` is an argument);
//! * `conditional_evaluate` - RFC 9110 precondition precedence;
//! * `cors_evaluate`        - the Fetch CORS check (and preflight);
//! * `cors_simulate_fetch`  - redirect chain hop by hop, then the final response;
//! * `vary_match`           - RFC 9111 §4.1 cache keys.
//!
//! Every finding sentence comes from the shipped rule pack (`hs-*` rules); the
//! judges only pick the rule and fill its parameters.  `JudgementError` is a
//! `ValueError` subclass in the legacy code, so caller mistakes surface as CLI
//! input errors (exit 2) with `<CODE>: <detail>` messages.

mod modes;
mod normalise;

use crate::organs::mojibake_forensics::pyrepr::py_repr_value;
use crate::records::{ev, rec, ERROR, INFO};
use modes::Policy;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;
use std::collections::HashMap;

const MODES: [&str; 5] = [
    "cache_evaluate",
    "conditional_evaluate",
    "cors_evaluate",
    "cors_simulate_fetch",
    "vary_match",
];
const DEFAULT_MODE: &str = "cache_evaluate";

// ------------------------------------------------------------------ catalogue

/// One rendered finding: `{"code", "spec_ref", "detail"}`.
pub struct Finding {
    pub code: String,
    pub detail: String,
    pub json: JsonValue,
}

/// A template parameter value; `text()` matches Python `str.format`.
#[derive(Clone)]
pub enum PVal {
    S(String),
    I(i64),
    B(bool),
    J(JsonValue),
}

impl PVal {
    fn text(&self) -> String {
        match self {
            PVal::S(s) => s.clone(),
            PVal::I(v) => v.to_string(),
            PVal::B(true) => "True".to_string(),
            PVal::B(false) => "False".to_string(),
            PVal::J(v) => organ_core::json::py_str(v),
        }
    }
}

fn key_error(name: &str) -> OrganError {
    OrganError::input("KeyError", format!("'{}'", name))
}

/// `str.format(**parameters)` for the placeholders the rule pack uses (`{name}`).
fn format_template(template: &str, params: &[(&str, PVal)]) -> Result<String, OrganError> {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '}' {
                j += 1;
            }
            if j >= chars.len() {
                return Err(key_error("unterminated format field"));
            }
            let name: String = chars[i + 1..j].iter().collect();
            match params.iter().find(|(k, _)| *k == name.as_str()) {
                Some((_, value)) => out.push_str(&value.text()),
                None => return Err(key_error(&name)),
            }
            i = j + 1;
        } else if c == '}' {
            if i + 1 < chars.len() && chars[i + 1] == '}' {
                out.push('}');
                i += 2;
                continue;
            }
            return Err(key_error("single '}' encountered in format string"));
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

/// The frozen default severity table (`default_settings.SEVERITY`).
fn default_severity(code: &str) -> Option<&'static str> {
    let decisive = [
        "CACHE_AGE_EXCEEDS_LIFETIME",
        "CACHE_EXPIRES_IN_PAST",
        "CACHE_MUST_REVALIDATE_STALE",
        "CACHE_NO_CACHE",
        "CACHE_NO_STORE",
        "CACHE_STALE_WHILE_REVALIDATE",
        "COND_IF_MATCH_FAILED",
        "COND_IF_MODIFIED_SINCE_NOT_MODIFIED",
        "COND_IF_NONE_MATCH_MATCHED",
        "COND_IF_UNMODIFIED_SINCE_FAILED",
        "CORS_DISALLOWED_HEADER_NOT_EXPOSED",
        "CORS_MISSING_ALLOW_CREDENTIALS",
        "CORS_MISSING_ALLOW_HEADERS",
        "CORS_MISSING_ALLOW_METHODS",
        "CORS_MISSING_ALLOW_ORIGIN",
        "CORS_ORIGIN_MISMATCH",
        "CORS_PREFLIGHT_REQUIRED",
        "CORS_REDIRECT_NOT_SAME_ORIGIN",
        "CORS_WILDCARD_WITH_CREDENTIALS",
        "VARY_FIELD_MISMATCH",
        "VARY_FIELD_MISSING",
        "VARY_STAR_NEVER_MATCHES",
    ];
    let informational = [
        "CACHE_HEURISTIC_FRESHNESS",
        "CACHE_INVALID_AGE",
        "CACHE_INVALID_MAX_AGE",
        "CACHE_MAX_AGE_ZERO",
        "COND_IGNORED_INVALID_DATE",
        "COND_WEAK_COMPARISON_USED",
        "CORS_MODE_OPAQUE",
        "CORS_NULL_ORIGIN",
        "VARY_DUPLICATE_FIELD",
    ];
    if decisive.contains(&code) {
        Some("decisive")
    } else if informational.contains(&code) {
        Some("informational")
    } else {
        None
    }
}

/// The frozen default `vary_normalization` rows (`default_settings.VARY_NORMALIZATION`).
fn default_policy(field: &str) -> Policy {
    match field {
        "accept" | "accept-encoding" | "accept-language" => Policy {
            case_sensitive: false,
            fold_whitespace: true,
            sort_comma_segments: true,
            trim: true,
        },
        "user-agent" => Policy {
            case_sensitive: true,
            fold_whitespace: false,
            sort_comma_segments: false,
            trim: true,
        },
        _ => Policy {
            case_sensitive: true,
            fold_whitespace: true,
            sort_comma_segments: false,
            trim: true,
        },
    }
}

fn parse_policy(value: &JsonValue) -> Result<Policy, OrganError> {
    let flag = |name: &str| -> Result<bool, OrganError> {
        value
            .get(name)
            .and_then(|v| v.as_bool())
            .ok_or_else(|| key_error(name))
    };
    Ok(Policy {
        case_sensitive: flag("case_sensitive")?,
        fold_whitespace: flag("fold_whitespace")?,
        sort_comma_segments: flag("sort_comma_segments")?,
        trim: flag("trim")?,
    })
}

/// `Catalogue(basis, settings)`: the basis-backed view of the legacy CATALOG.
pub struct Catalogue<'a> {
    basis: &'a Basis,
    thresholds: Option<&'a JsonValue>,
}

impl<'a> Catalogue<'a> {
    fn severity(&self, code: &str) -> Result<String, OrganError> {
        match self.thresholds {
            None => default_severity(code)
                .map(|s| s.to_string())
                .ok_or_else(|| key_error(code)),
            Some(settings) => settings
                .get("severity")
                .and_then(|table| table.get(code))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| key_error(code)),
        }
    }

    fn vary_policy(&self, field: &str) -> Result<Policy, OrganError> {
        match self.thresholds {
            None => Ok(default_policy(field)),
            Some(settings) => {
                let table = settings
                    .get("vary_normalization")
                    .ok_or_else(|| key_error("vary_normalization"))?;
                let default = table.get("default").ok_or_else(|| key_error("default"))?;
                let row = table
                    .get("fields")
                    .and_then(|fields| fields.get(field))
                    .unwrap_or(default);
                parse_policy(row)
            }
        }
    }

    fn hex_prefix(&self) -> Result<usize, OrganError> {
        match self.thresholds {
            None => Ok(16),
            Some(settings) => {
                let n = settings
                    .get("preflight_cache_key")
                    .and_then(|key| key.get("hex_prefix"))
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| key_error("hex_prefix"))?;
                Ok(if n < 0 { 0 } else { n as usize })
            }
        }
    }

    /// Render one finding: wording comes from the rule pack, never from here.
    fn finding(&self, code: &str, params: &[(&str, PVal)]) -> Result<Finding, OrganError> {
        let rule = self.basis.require_rule(code)?;
        let source = rule.source.as_str();
        const MARKER: &str = "出处：";
        let spec_refs: Vec<String> = match source.find(MARKER) {
            Some(pos) => source[pos + MARKER.len()..]
                .split("; ")
                .map(|s| s.to_string())
                .collect(),
            None => Vec::new(),
        };
        let detail = format_template(&rule.text, params)?;
        let json = JsonValue::obj(vec![
            ("code", JsonValue::str(code)),
            (
                "spec_ref",
                JsonValue::arr(spec_refs.into_iter().map(JsonValue::str).collect()),
            ),
            ("detail", JsonValue::str(detail.clone())),
        ]);
        Ok(Finding {
            code: code.to_string(),
            detail,
            json,
        })
    }
}

// ------------------------------------------------------------------ records

/// `(finding, path)` pairs, in the order the judges produced them.
fn collect_pairs(mode: &str, result: &JsonValue) -> Vec<(JsonValue, String)> {
    let mut pairs: Vec<(JsonValue, String)> = Vec::new();
    if mode == "cors_simulate_fetch" {
        let hops = match result.get("hops").and_then(|v| v.as_array()) {
            Some(hops) => hops,
            None => return pairs,
        };
        for (index, hop) in hops.iter().enumerate() {
            let url = hop.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(findings) = hop.get("violations").and_then(|v| v.as_array()) {
                for finding in findings {
                    pairs.push((finding.clone(), format!("hop[{}]:{}", index, url)));
                }
            }
        }
        return pairs;
    }
    let key = match mode {
        "cache_evaluate" | "vary_match" => "reasons",
        "conditional_evaluate" => "explain",
        "cors_evaluate" => "violations",
        _ => "",
    };
    if let Some(findings) = result.get(key).and_then(|v| v.as_array()) {
        for finding in findings {
            pairs.push((finding.clone(), "result".to_string()));
        }
    }
    pairs
}

fn collect_records(
    mode: &str,
    result: &JsonValue,
    catalog: &Catalogue,
    basis: &Basis,
) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    let mut counters: HashMap<(String, String), usize> = HashMap::new();
    for (finding, path) in collect_pairs(mode, result) {
        let code = finding
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let detail = finding
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let severity = catalog.severity(&code)?;
        let verdict = if severity == "decisive" { ERROR } else { INFO };
        let count = {
            let slot = counters.entry((code.clone(), path.clone())).or_insert(0);
            *slot += 1;
            *slot
        };
        let path = if count > 1 {
            format!("{}#{}", path, count)
        } else {
            path
        };
        let spec_ref = finding
            .get("spec_ref")
            .and_then(|v| v.as_array())
            .map(|items| items.to_vec())
            .unwrap_or_default();
        let record = rec(
            basis,
            &code,
            verdict,
            &detail,
            &path,
            ev(vec![
                ("mode", JsonValue::str(mode)),
                ("code", JsonValue::str(code.clone())),
                ("detail", JsonValue::str(detail.clone())),
                ("spec_ref", JsonValue::Array(spec_ref)),
                ("severity", JsonValue::str(severity.clone())),
            ]),
        )?;
        records.push(record);
    }
    Ok(records)
}

fn summary_record(
    mode: &str,
    result: &JsonValue,
    records: &[Record],
    basis: &Basis,
) -> Result<Record, OrganError> {
    let errors = records.iter().filter(|r| r.verdict == ERROR).count();
    let infos = records.iter().filter(|r| r.verdict == INFO).count();
    let message = format!(
        "mode={}：findings={}（decisive→error {} / informational→info {}）",
        mode,
        records.len(),
        errors,
        infos
    );
    rec(
        basis,
        "hs-summary",
        INFO,
        &message,
        "summary",
        ev(vec![
            ("mode", JsonValue::str(mode)),
            ("records", JsonValue::Int(records.len() as i64)),
            ("error", JsonValue::Int(errors as i64)),
            ("info", JsonValue::Int(infos as i64)),
            ("result", result.clone()),
        ]),
    )
}

// ------------------------------------------------------------------ entry

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode: &str = match subject.get("mode") {
        None => DEFAULT_MODE,
        Some(value) => match value.as_str() {
            Some(name) if MODES.contains(&name) => name,
            _ => {
                return Err(OrganError::value_error(format!(
                    "mode 必须是 {} 之一，实际 {}",
                    MODES.join("/"),
                    py_repr_value(value)
                )))
            }
        },
    };
    let arguments = match subject.get("arguments") {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(OrganError::value_error(
                "arguments 必须是对象（工具参数，与旧仓 tools/call 的 arguments 同参）",
            ))
        }
    };
    let thresholds: Option<&JsonValue> = match subject.get("thresholds") {
        None | Some(JsonValue::Null) => None,
        Some(v) if v.as_object().is_some() => Some(v),
        Some(_) => {
            return Err(OrganError::value_error(
                "thresholds 必须是对象（severity / vary_normalization / preflight_cache_key）",
            ))
        }
    };
    let catalog = Catalogue { basis, thresholds };

    let result = match mode {
        "cache_evaluate" => modes::evaluate_cache(arguments, &catalog)?,
        "conditional_evaluate" => modes::evaluate_conditional(arguments, &catalog)?,
        "cors_evaluate" => modes::evaluate_cors(arguments, &catalog)?,
        "cors_simulate_fetch" => modes::evaluate_fetch(arguments, &catalog)?,
        _ => modes::evaluate_vary(arguments, &catalog)?,
    };
    let mut records = collect_records(mode, &result, &catalog, basis)?;
    records.push(summary_record(mode, &result, &records, basis)?);
    Ok(records)
}
