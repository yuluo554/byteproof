//! 判定层：台账 -> findings（旧仓 `hygiene` 的九族规则）。
//! 1:1 port of `cert_ledger/hygiene.py`.

use super::spec::{self, block_rule, code_rule};
use super::timebase::{add_days, format_utc, parse_stamp, AsOf};
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Finding {
    pub rule_id: String,
    pub code: String,
    pub severity: String,
    pub subject: String,
    pub fingerprint: String,
    pub evidence: JsonValue,
    pub block: String,
}

fn text_js(value: Option<&JsonValue>) -> String {
    match value {
        None => String::new(),
        Some(v) => py_str(v),
    }
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// `int(s, base)`（Python 接受 0x/0o/0b 前缀与下划线）。
fn parse_int_base(s: &str, base: u32) -> Result<i64, OrganError> {
    let fail = || {
        OrganError::value_error(format!(
            "invalid literal for int() with base {}: {}",
            base,
            py_repr_str(s)
        ))
    };
    let text = s.trim_matches(is_py_space);
    if text.is_empty() {
        return Err(fail());
    }
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    let mut neg = false;
    if chars[i] == '+' || chars[i] == '-' {
        neg = chars[i] == '-';
        i += 1;
    }
    if i + 1 < chars.len() && chars[i] == '0' {
        let c2 = chars[i + 1].to_ascii_lowercase();
        let prefix_ok =
            (base == 16 && c2 == 'x') || (base == 8 && c2 == 'o') || (base == 2 && c2 == 'b');
        if prefix_ok {
            i += 2;
        }
    }
    let mut acc: i64 = 0;
    let mut digits = 0usize;
    let mut prev_underscore = false;
    while i < chars.len() {
        let c = chars[i];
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

pub fn get_dotted<'a>(policy: &'a JsonValue, dotted: &str) -> Option<&'a JsonValue> {
    let mut node = policy;
    for part in dotted.split('.') {
        let obj = node.as_object()?;
        node = obj.iter().find(|(k, _)| k == part).map(|(_, v)| v)?;
    }
    Some(node)
}

pub fn require_dotted<'a>(
    policy: &'a JsonValue,
    dotted: &str,
) -> Result<&'a JsonValue, OrganError> {
    get_dotted(policy, dotted)
        .ok_or_else(|| OrganError::value_error(format!("策略缺字段：{}", dotted)))
}

fn merge_policy(base: &JsonValue, overrides: &JsonValue) -> JsonValue {
    let mut result: Vec<(String, JsonValue)> = match base.as_object() {
        Some(pairs) => pairs.to_vec(),
        None => Vec::new(),
    };
    if let Some(pairs) = overrides.as_object() {
        for (key, value) in pairs {
            let merged = match result.iter().find(|(k, _)| k == key) {
                Some((_, existing))
                    if value.as_object().is_some() && existing.as_object().is_some() =>
                {
                    Some(merge_policy(existing, value))
                }
                _ => None,
            };
            let new_value = merged.unwrap_or_else(|| value.clone());
            if let Some(slot) = result.iter_mut().find(|(k, _)| k == key) {
                slot.1 = new_value;
            } else {
                result.push((key.clone(), new_value));
            }
        }
    }
    JsonValue::Object(result)
}

fn level_ok(value: &JsonValue) -> bool {
    value
        .as_str()
        .map(|s| spec::LEVELS.contains(&s))
        .unwrap_or(false)
}

/// 随包默认策略 + `subject.policy` 深合并。
pub fn resolve_policy(overrides: Option<&JsonValue>) -> Result<JsonValue, OrganError> {
    let overrides_pair; // keep value alive
    let overrides_ref: &JsonValue = match overrides {
        None | Some(JsonValue::Null) => {
            overrides_pair = JsonValue::Object(Vec::new());
            &overrides_pair
        }
        Some(v) => {
            overrides_pair = v.clone();
            &overrides_pair
        }
    };
    if overrides_ref.as_object().is_none() {
        return Err(OrganError::value_error("subject.policy 必须是对象"));
    }
    let policy = merge_policy(&spec::default_policy(), overrides_ref);
    for block in spec::RULE_BLOCKS {
        let value = require_dotted(&policy, &format!("{}.level", block))?;
        if !level_ok(value) {
            return Err(OrganError::value_error(format!(
                "{}.level 非法：{}（允许 ERROR/WARN/INFO/off）",
                block,
                value.py_repr()
            )));
        }
    }
    let default = require_dotted(&policy, "hygiene.diagnostics.default")?;
    if !level_ok(default) {
        return Err(OrganError::value_error(format!(
            "hygiene.diagnostics.default 非法：{}",
            default.py_repr()
        )));
    }
    if let Some(JsonValue::Object(pairs)) = get_dotted(&policy, "hygiene.diagnostics.codes") {
        for (code, value) in pairs {
            if !level_ok(value) {
                return Err(OrganError::value_error(format!(
                    "hygiene.diagnostics.codes.{} 非法：{}",
                    code,
                    value.py_repr()
                )));
            }
        }
    }
    let fail_on = require_dotted(&policy, "report.default_fail_on")?;
    let fail_ok = fail_on
        .as_str()
        .map(|s| spec::FAIL_ON_VALUES.contains(&s))
        .unwrap_or(false);
    if !fail_ok {
        return Err(OrganError::value_error(format!(
            "report.default_fail_on 非法：{}",
            fail_on.py_repr()
        )));
    }
    for (dotted, minimum) in [
        ("hygiene.expiring.warn_days", 0i64),
        ("hygiene.cliff.window_days", 1i64),
        ("hygiene.cliff.min_count", 1i64),
        ("hygiene.weak_key.rsa.min_bits", 1i64),
    ] {
        let value = require_dotted(&policy, dotted)?;
        let ok = match value {
            JsonValue::Int(i) => *i >= minimum,
            JsonValue::BigInt(_) => true,
            _ => false,
        };
        if !ok {
            return Err(OrganError::value_error(format!(
                "{} 必须是 >= {} 的整数",
                dotted, minimum
            )));
        }
    }
    let curves = require_dotted(&policy, "hygiene.weak_key.ec.allowed_curves")?;
    let curves_ok = match curves {
        JsonValue::Array(items) => items.iter().all(|item| item.as_str().is_some()),
        _ => false,
    };
    if !curves_ok {
        return Err(OrganError::value_error(
            "hygiene.weak_key.ec.allowed_curves 必须是字符串数组",
        ));
    }
    let digests = require_dotted(&policy, "hygiene.weak_sig.forbidden_digests")?;
    if digests.as_array().is_none() {
        return Err(OrganError::value_error(
            "hygiene.weak_sig.forbidden_digests 必须是数组",
        ));
    }
    let max_mode = require_dotted(&policy, "hygiene.permissions.max_posix_mode")?;
    if parse_int_base(&py_str(max_mode), 8).is_err() {
        return Err(OrganError::value_error(
            "hygiene.permissions.max_posix_mode 必须是八进制字符串",
        ));
    }
    Ok(policy)
}

pub struct RuleSet {
    pub policy: JsonValue,
    pub findings: Vec<Finding>,
    pub suppressed: BTreeMap<String, i64>,
}

impl RuleSet {
    pub fn new(policy: JsonValue) -> RuleSet {
        RuleSet {
            policy,
            findings: Vec::new(),
            suppressed: BTreeMap::new(),
        }
    }

    fn level(&self, block: &str) -> Result<String, OrganError> {
        let value = require_dotted(&self.policy, &format!("{}.level", block))?;
        Ok(py_str(value))
    }

    fn suppress(&mut self, code: &str) {
        *self.suppressed.entry(code.to_string()).or_insert(0) += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(
        &mut self,
        block: &str,
        code: &str,
        subject: &str,
        fingerprint: &str,
        evidence: JsonValue,
        rule_id: Option<&str>,
    ) -> Result<(), OrganError> {
        let level = self.level(block)?;
        if level == "off" {
            self.suppress(code);
            return Ok(());
        }
        let rule = match rule_id {
            Some(r) => r.to_string(),
            None => match code_rule(code) {
                Some(r) => r.to_string(),
                None => block_rule(block).unwrap_or("").to_string(),
            },
        };
        self.findings.push(Finding {
            rule_id: rule,
            code: code.to_string(),
            severity: level,
            subject: subject.to_string(),
            fingerprint: fingerprint.to_string(),
            evidence,
            block: block.to_string(),
        });
        Ok(())
    }

    fn emit_failure(&mut self, code: &str, evidence: JsonValue) -> Result<(), OrganError> {
        let block = "hygiene.diagnostics";
        let default_level = require_dotted(&self.policy, "hygiene.diagnostics.default")?.clone();
        let dotted = format!("hygiene.diagnostics.codes.{}", code);
        let value = get_dotted(&self.policy, &dotted)
            .cloned()
            .unwrap_or(default_level);
        let level = py_str(&value);
        if level == "off" {
            self.suppress(code);
            return Ok(());
        }
        self.findings.push(Finding {
            rule_id: spec::RULE_DIAGNOSTIC.to_string(),
            code: code.to_string(),
            severity: level,
            subject: String::new(),
            fingerprint: String::new(),
            evidence,
            block: block.to_string(),
        });
        Ok(())
    }
}

fn display_of(value: Option<&JsonValue>) -> String {
    match value {
        Some(JsonValue::Object(pairs)) => match pairs.iter().find(|(k, _)| k == "display") {
            Some((_, v)) => py_str(v),
            None => String::new(),
        },
        Some(v) if v.truthy() => py_str(v),
        _ => String::new(),
    }
}

fn obj_items(ledger: &JsonValue, field: &str) -> Vec<JsonValue> {
    match ledger.get(field) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter(|item| item.as_object().is_some())
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

fn num_of(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Int(i) => Some(*i),
        JsonValue::Bool(b) => Some(if *b { 1 } else { 0 }),
        JsonValue::BigInt(s) => s.parse().ok(),
        _ => None,
    }
}

fn expiry_rules(rules: &mut RuleSet, certs: &[JsonValue], as_of: &AsOf) -> Result<(), OrganError> {
    let warn_days = require_dotted(&rules.policy, "hygiene.expiring.warn_days")?
        .as_i64()
        .unwrap_or(0);
    let warn_end = add_days(as_of.seconds, warn_days);
    for cert in certs {
        let not_after = match parse_stamp(cert.get("not_after")) {
            Some(v) => v,
            None => continue,
        };
        let reference = text_js(cert.get("fingerprint_sha256"));
        let not_after_raw = cert
            .get("not_after")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let display = display_of(cert.get("subject"));
        if not_after < as_of.seconds {
            let days_over = (as_of.seconds - not_after).div_euclid(86400);
            rules.emit(
                "hygiene.expired",
                "EXPIRED",
                &display,
                &reference,
                JsonValue::obj(vec![
                    ("not_after", not_after_raw),
                    ("as_of", JsonValue::str(as_of.iso())),
                    ("days_over", JsonValue::Int(days_over)),
                ]),
                None,
            )?;
        } else if not_after < warn_end {
            let d = not_after - as_of.seconds;
            let days_left = -((-d).div_euclid(86400));
            rules.emit(
                "hygiene.expiring",
                "EXPIRING",
                &display,
                &reference,
                JsonValue::obj(vec![
                    ("not_after", not_after_raw),
                    ("as_of", JsonValue::str(as_of.iso())),
                    ("days_left", JsonValue::Int(days_left)),
                    ("warn_days", JsonValue::Int(warn_days)),
                ]),
                None,
            )?;
        }
    }
    Ok(())
}

fn cliff_rule(rules: &mut RuleSet, certs: &[JsonValue], as_of: &AsOf) -> Result<(), OrganError> {
    let window_days = require_dotted(&rules.policy, "hygiene.cliff.window_days")?
        .as_i64()
        .unwrap_or(0);
    let min_count = require_dotted(&rules.policy, "hygiene.cliff.min_count")?
        .as_i64()
        .unwrap_or(0);
    let window_end = add_days(as_of.seconds, window_days);
    let mut expiring: BTreeMap<String, ()> = BTreeMap::new();
    for cert in certs {
        let not_after = match parse_stamp(cert.get("not_after")) {
            Some(v) => v,
            None => continue,
        };
        if as_of.seconds <= not_after && not_after < window_end {
            expiring.insert(text_js(cert.get("fingerprint_sha256")), ());
        }
    }
    if (expiring.len() as i64) < min_count {
        return Ok(());
    }
    let fingerprints: Vec<JsonValue> = expiring.keys().map(|k| JsonValue::str(k.clone())).collect();
    rules.emit(
        "hygiene.cliff",
        "EXPIRY_CLIFF",
        "",
        "",
        JsonValue::obj(vec![
            ("window_start", JsonValue::str(as_of.iso())),
            ("window_end", JsonValue::str(format_utc(window_end))),
            ("window_days", JsonValue::Int(window_days)),
            ("min_count", JsonValue::Int(min_count)),
            ("count", JsonValue::Int(expiring.len() as i64)),
            ("fingerprints", JsonValue::Array(fingerprints)),
        ]),
        None,
    )?;
    Ok(())
}

fn strength_rules(rules: &mut RuleSet, certs: &[JsonValue]) -> Result<(), OrganError> {
    let rsa_min = require_dotted(&rules.policy, "hygiene.weak_key.rsa.min_bits")?
        .as_i64()
        .unwrap_or(0);
    let allowed: Vec<String> =
        match require_dotted(&rules.policy, "hygiene.weak_key.ec.allowed_curves")? {
            JsonValue::Array(items) => items.iter().map(py_str).collect(),
            _ => Vec::new(),
        };
    let forbidden: Vec<String> =
        match require_dotted(&rules.policy, "hygiene.weak_sig.forbidden_digests")? {
            JsonValue::Array(items) => items
                .iter()
                .map(|item| py_str(item).to_lowercase())
                .collect(),
            _ => Vec::new(),
        };
    let nist_enabled = require_dotted(&rules.policy, "hygiene.nist_2031.enabled")
        .map(|v| v.truthy())
        .unwrap_or(false);
    let nist_bits = require_dotted(&rules.policy, "hygiene.nist_2031.bits")?
        .as_i64()
        .unwrap_or(0);
    let nist_statement = get_dotted(&rules.policy, "hygiene.nist_2031.statement")
        .map(py_str)
        .unwrap_or_default();
    let allowed_json: Vec<JsonValue> = allowed.iter().map(|c| JsonValue::str(c.clone())).collect();
    let forbidden_json: Vec<JsonValue> = forbidden
        .iter()
        .map(|c| JsonValue::str(c.clone()))
        .collect();

    for cert in certs {
        let display = display_of(cert.get("subject"));
        let fingerprint = text_js(cert.get("fingerprint_sha256"));
        let algo = text_js(cert.get("key_algo"));
        let bits = cert.get("key_bits").cloned().unwrap_or(JsonValue::Null);
        let curve = cert.get("curve").cloned().unwrap_or(JsonValue::Null);

        let bits_int = num_of(&bits);
        if algo == "rsa" && bits_int.map(|b| b < rsa_min).unwrap_or(false) {
            rules.emit(
                "hygiene.weak_key.rsa",
                "WEAK_KEY",
                &display,
                &fingerprint,
                JsonValue::obj(vec![
                    ("key_algo", JsonValue::str("rsa")),
                    ("key_bits", bits.clone()),
                    ("min_bits", JsonValue::Int(rsa_min)),
                ]),
                Some(spec::RULE_WEAK_KEY_RSA),
            )?;
        } else if algo == "ec" && !curve.is_null() {
            let in_allowed = allowed
                .iter()
                .any(|c| curve.as_str().map(|s| s == c.as_str()).unwrap_or(false));
            if !in_allowed {
                rules.emit(
                    "hygiene.weak_key.ec",
                    "WEAK_KEY",
                    &display,
                    &fingerprint,
                    JsonValue::obj(vec![
                        ("key_algo", JsonValue::str("ec")),
                        ("curve", curve.clone()),
                        ("allowed_curves", JsonValue::Array(allowed_json.clone())),
                    ]),
                    Some(spec::RULE_WEAK_KEY_EC),
                )?;
            }
        }

        let sig_algo_raw = cert
            .get("sig_algo")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let digest = spec::signature_name(&text_js(cert.get("sig_algo")));
        if forbidden.iter().any(|name| digest.contains(name.as_str())) {
            rules.emit(
                "hygiene.weak_sig",
                "WEAK_SIG",
                &display,
                &fingerprint,
                JsonValue::obj(vec![
                    ("sig_algo", sig_algo_raw),
                    ("sig_algo_name", JsonValue::str(digest)),
                    (
                        "forbidden_digests",
                        JsonValue::Array(forbidden_json.clone()),
                    ),
                ]),
                None,
            )?;
        }

        if nist_enabled && algo == "rsa" && bits_int.map(|b| b == nist_bits).unwrap_or(false) {
            rules.emit(
                "hygiene.nist_2031",
                "POLICY_NIST_2031",
                &display,
                &fingerprint,
                JsonValue::obj(vec![
                    ("key_algo", JsonValue::str("rsa")),
                    ("key_bits", bits.clone()),
                    ("statement", JsonValue::str(nist_statement.clone())),
                ]),
                None,
            )?;
        }
    }
    Ok(())
}

fn key_hygiene_rules(rules: &mut RuleSet, keys: &[JsonValue]) -> Result<(), OrganError> {
    let max_mode_value =
        require_dotted(&rules.policy, "hygiene.permissions.max_posix_mode")?.clone();
    let permitted = parse_int_base(&py_str(&max_mode_value), 8)?;
    for key in keys {
        let spki = match key.get("spki_sha256") {
            Some(v) if v.truthy() => py_str(v),
            _ => String::new(),
        };
        let encrypted = key.get("encrypted").map(|v| v.truthy()).unwrap_or(false);
        if !encrypted {
            let source_count = match key.get("sources") {
                Some(JsonValue::Array(items)) => items.len() as i64,
                Some(JsonValue::Object(pairs)) => pairs.len() as i64,
                _ => 0,
            };
            rules.emit(
                "hygiene.private_key",
                "PRIVATE_KEY_UNENCRYPTED",
                "",
                &spki,
                JsonValue::obj(vec![
                    ("encrypted", JsonValue::Bool(false)),
                    ("sources", JsonValue::Int(source_count)),
                ]),
                None,
            )?;
        }
        let sources: Vec<JsonValue> = match key.get("sources") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        for item in &sources {
            if item.as_object().is_none() {
                continue;
            }
            let mode = item.get("posix_mode").cloned().unwrap_or(JsonValue::Null);
            if !mode.truthy() {
                continue;
            }
            let actual = parse_int_base(&py_str(&mode), 8)?;
            if (actual & !permitted & 0o777) != 0 {
                rules.emit(
                    "hygiene.permissions",
                    "PERMISSION_TOO_OPEN",
                    "",
                    &spki,
                    JsonValue::obj(vec![
                        (
                            "path",
                            item.get("path")
                                .cloned()
                                .unwrap_or_else(|| JsonValue::str("")),
                        ),
                        ("posix_mode", JsonValue::str(py_str(&mode))),
                        ("max_posix_mode", JsonValue::str(py_str(&max_mode_value))),
                    ]),
                    None,
                )?;
            }
        }
    }
    Ok(())
}

fn pairing_rules(
    rules: &mut RuleSet,
    certs: &[JsonValue],
    keys: &[JsonValue],
) -> Result<(), OrganError> {
    let mut key_spkis: Vec<String> = Vec::new();
    for key in keys {
        if let Some(v) = key.get("spki_sha256") {
            if v.truthy() {
                let s = py_str(v);
                if !key_spkis.contains(&s) {
                    key_spkis.push(s);
                }
            }
        }
    }
    let mut cert_spkis: Vec<String> = Vec::new();
    for cert in certs {
        if let Some(v) = cert.get("spki_sha256") {
            if v.truthy() {
                let s = py_str(v);
                if !cert_spkis.contains(&s) {
                    cert_spkis.push(s);
                }
            }
        }
    }
    for cert in certs {
        let spki = match cert.get("spki_sha256") {
            Some(v) if v.truthy() => py_str(v),
            _ => String::new(),
        };
        if spki.is_empty() {
            continue;
        }
        if !key_spkis.contains(&spki) {
            rules.emit(
                "hygiene.orphans",
                "ORPHAN_CERT",
                &display_of(cert.get("subject")),
                &text_js(cert.get("fingerprint_sha256")),
                JsonValue::obj(vec![
                    ("spki_sha256", JsonValue::str(spki.clone())),
                    ("paired", JsonValue::Bool(false)),
                ]),
                Some(spec::RULE_ORPHAN_CERT),
            )?;
        }
    }
    for key in keys {
        let spki = match key.get("spki_sha256") {
            Some(v) if v.truthy() => py_str(v),
            _ => String::new(),
        };
        if spki.is_empty() {
            continue;
        }
        if !cert_spkis.contains(&spki) {
            rules.emit(
                "hygiene.orphans",
                "ORPHAN_KEY",
                "",
                &spki,
                JsonValue::obj(vec![
                    ("spki_sha256", JsonValue::str(spki.clone())),
                    ("paired", JsonValue::Bool(false)),
                ]),
                Some(spec::RULE_ORPHAN_KEY),
            )?;
        }
    }
    Ok(())
}

fn source_paths(sources: &[JsonValue]) -> JsonValue {
    let paths: Vec<JsonValue> = sources
        .iter()
        .filter(|item| item.as_object().is_some())
        .map(|item| {
            item.get("path")
                .cloned()
                .unwrap_or_else(|| JsonValue::str(""))
        })
        .collect();
    JsonValue::Array(paths)
}

fn duplicate_rules(
    rules: &mut RuleSet,
    certs: &[JsonValue],
    keys: &[JsonValue],
) -> Result<(), OrganError> {
    for cert in certs {
        let sources: Vec<JsonValue> = match cert.get("sources") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        if sources.len() > 1 {
            rules.emit(
                "hygiene.duplicates",
                "DUPLICATE_CERT",
                &display_of(cert.get("subject")),
                &text_js(cert.get("fingerprint_sha256")),
                JsonValue::obj(vec![
                    ("sources", JsonValue::Int(sources.len() as i64)),
                    ("paths", source_paths(&sources)),
                ]),
                Some(spec::RULE_DUPLICATE_CERT),
            )?;
        }
    }
    for key in keys {
        let sources: Vec<JsonValue> = match key.get("sources") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        if sources.len() > 1 {
            let fp = match key.get("spki_sha256") {
                Some(v) if v.truthy() => py_str(v),
                _ => String::new(),
            };
            rules.emit(
                "hygiene.duplicates",
                "DUPLICATE_KEY",
                "",
                &fp,
                JsonValue::obj(vec![
                    ("sources", JsonValue::Int(sources.len() as i64)),
                    ("paths", source_paths(&sources)),
                ]),
                Some(spec::RULE_DUPLICATE_KEY),
            )?;
        }
    }
    Ok(())
}

fn container_rules(rules: &mut RuleSet, containers: &[JsonValue]) -> Result<(), OrganError> {
    for container in containers {
        let path = text_js(container.get("path"));
        let entries: Vec<JsonValue> = match container.get("entries") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter(|item| item.as_object().is_some())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let unreadable = container
            .get("unreadable")
            .cloned()
            .unwrap_or(JsonValue::Null);
        if unreadable.truthy() {
            rules.emit_failure(
                "CONTAINER_UNREADABLE",
                JsonValue::obj(vec![
                    ("path", JsonValue::str(path)),
                    ("reason", JsonValue::str(py_str(&unreadable))),
                ]),
            )?;
            continue;
        }
        let has_key_flag = container
            .get("has_private_key")
            .map(|v| v.truthy())
            .unwrap_or(false);
        let has_private = entries
            .iter()
            .any(|item| item.get("entry_type").and_then(|v| v.as_str()) == Some("privateKey"));
        let has_other = entries
            .iter()
            .any(|item| item.get("entry_type").and_then(|v| v.as_str()) != Some("privateKey"));
        if (has_key_flag || has_private) && has_other {
            rules.emit(
                "hygiene.container_truststore",
                "CONTAINER_TRUSTSTORE_WITH_KEY",
                "",
                "",
                JsonValue::obj(vec![
                    ("path", JsonValue::str(path.clone())),
                    ("entries", JsonValue::Int(entries.len() as i64)),
                ]),
                None,
            )?;
        }
        let password_empty = container
            .get("password")
            .and_then(|v| v.as_str())
            .map(|s| s == "empty")
            .unwrap_or(false);
        if password_empty {
            rules.emit(
                "hygiene.container_password",
                "CONTAINER_EMPTY_PASSWORD",
                "",
                "",
                JsonValue::obj(vec![("path", JsonValue::str(path))]),
                None,
            )?;
        }
    }
    Ok(())
}

fn diagnostic_rules(rules: &mut RuleSet, diagnostics: &[JsonValue]) -> Result<(), OrganError> {
    for item in diagnostics {
        let code = text_js(item.get("code"));
        if code.is_empty() {
            continue;
        }
        rules.emit_failure(
            &code,
            JsonValue::obj(vec![
                (
                    "path",
                    item.get("path")
                        .cloned()
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
                (
                    "stage",
                    item.get("stage")
                        .cloned()
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
                (
                    "detail",
                    item.get("detail")
                        .cloned()
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
            ]),
        )?;
    }
    Ok(())
}

pub struct HygieneResult {
    pub findings: Vec<Finding>,
    pub suppressed: BTreeMap<String, i64>,
    pub summary: JsonValue,
}

/// 对一份台账跑九族规则，返回 findings + suppressed + 计数（确定性排序）。
pub fn evaluate_findings(
    ledger: &JsonValue,
    policy: &JsonValue,
    as_of: &AsOf,
) -> Result<HygieneResult, OrganError> {
    let mut rules = RuleSet::new(policy.clone());
    let certs = obj_items(ledger, "certs");
    let keys = obj_items(ledger, "keys");
    let diagnostics = obj_items(ledger, "diagnostics");
    let containers = obj_items(ledger, "containers");

    expiry_rules(&mut rules, &certs, as_of)?;
    cliff_rule(&mut rules, &certs, as_of)?;
    strength_rules(&mut rules, &certs)?;
    key_hygiene_rules(&mut rules, &keys)?;
    pairing_rules(&mut rules, &certs, &keys)?;
    duplicate_rules(&mut rules, &certs, &keys)?;
    container_rules(&mut rules, &containers)?;
    diagnostic_rules(&mut rules, &diagnostics)?;

    let mut findings = rules.findings.clone();
    findings.sort_by(|a, b| {
        spec::severity_rank(&a.severity)
            .cmp(&spec::severity_rank(&b.severity))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.subject.cmp(&b.subject))
            .then_with(|| a.fingerprint.cmp(&b.fingerprint))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });

    let mut by_severity: Vec<(String, JsonValue)> = vec![
        ("ERROR".to_string(), JsonValue::Int(0)),
        ("WARN".to_string(), JsonValue::Int(0)),
        ("INFO".to_string(), JsonValue::Int(0)),
    ];
    for finding in &findings {
        let entry = by_severity.iter_mut().find(|(k, _)| *k == finding.severity);
        match entry {
            Some((_, JsonValue::Int(n))) => *n += 1,
            _ => by_severity.push((finding.severity.clone(), JsonValue::Int(1))),
        }
    }
    let suppressed_map = rules.suppressed.clone();
    let suppressed_total: i64 = suppressed_map.values().sum();
    let suppressed_json = JsonValue::Object(
        suppressed_map
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
            .collect(),
    );
    let summary = JsonValue::obj(vec![
        (
            "records",
            JsonValue::obj(vec![
                ("certs", JsonValue::Int(certs.len() as i64)),
                ("keys", JsonValue::Int(keys.len() as i64)),
                ("diagnostics", JsonValue::Int(diagnostics.len() as i64)),
            ]),
        ),
        ("findings", JsonValue::Int(findings.len() as i64)),
        ("by_severity", JsonValue::Object(by_severity)),
        ("suppressed", JsonValue::Int(suppressed_total)),
        ("suppressed_by_code", suppressed_json),
    ]);
    Ok(HygieneResult {
        findings,
        suppressed: suppressed_map,
        summary,
    })
}

/// 旧仓 `render._exit_code`：任一 finding 的等级 <= 阈值即阻断（`none` 永不）。
pub fn threshold_reached(findings: &[Finding], threshold: &str) -> bool {
    if threshold == "none" {
        return false;
    }
    let limit = spec::severity_rank(threshold);
    findings
        .iter()
        .any(|finding| spec::severity_rank(&finding.severity) <= limit)
}

/// 到期表行（只取 EXPIRED / EXPIRING），按 (not_after, fingerprint) 排序。
pub fn expiry_rows(findings: &[Finding]) -> Vec<JsonValue> {
    let mut rows: Vec<JsonValue> = Vec::new();
    for finding in findings {
        if finding.code != "EXPIRED" && finding.code != "EXPIRING" {
            continue;
        }
        let empty = JsonValue::Object(Vec::new());
        let evidence: &JsonValue = if finding.evidence.truthy() {
            &finding.evidence
        } else {
            &empty
        };
        let days = if finding.code == "EXPIRED" {
            evidence
                .get("days_over")
                .cloned()
                .unwrap_or(JsonValue::Null)
        } else {
            evidence
                .get("days_left")
                .cloned()
                .unwrap_or(JsonValue::Null)
        };
        let not_after = evidence.get("not_after").map(py_str).unwrap_or_default();
        rows.push(JsonValue::obj(vec![
            ("not_after", JsonValue::str(not_after)),
            ("state", JsonValue::str(finding.code.clone())),
            ("days", days),
            ("subject", JsonValue::str(finding.subject.clone())),
            ("fingerprint", JsonValue::str(finding.fingerprint.clone())),
        ]));
    }
    rows.sort_by(|a, b| {
        let ka = (text_js(a.get("not_after")), text_js(a.get("fingerprint")));
        let kb = (text_js(b.get("not_after")), text_js(b.get("fingerprint")));
        ka.cmp(&kb)
    });
    rows
}
