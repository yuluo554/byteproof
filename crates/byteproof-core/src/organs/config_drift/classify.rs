//! config-drift impact classification (port of \`auditors/config_drift/classify.py\`).

use super::value::{self, Canonical, EvalErr};
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use std::cmp::Ordering;
use std::collections::HashMap;

pub const RESOURCE_SHRINK: &str = "资源·收缩";
pub const DEPLOY_SHRINK: &str = "部署·收缩";
pub const IMAGE_CHANGE: &str = "镜像·变更";
pub const EXPOSURE: &str = "接口·暴露";
pub const CONFIG_CHANGE: &str = "配置·新增·移除";
pub const COSMETIC: &str = "纯书写";

pub const BEHAVIORAL: [&str; 5] = [
    RESOURCE_SHRINK,
    DEPLOY_SHRINK,
    IMAGE_CHANGE,
    EXPOSURE,
    CONFIG_CHANGE,
];
pub const ALL_CLASSES: [&str; 6] = [
    RESOURCE_SHRINK,
    DEPLOY_SHRINK,
    IMAGE_CHANGE,
    EXPOSURE,
    CONFIG_CHANGE,
    COSMETIC,
];

pub const KIND_CHANGED: &str = "changed";
pub const KIND_ADDED: &str = "added";
pub const KIND_REMOVED: &str = "removed";
pub const KIND_COSMETIC: &str = "cosmetic";
pub const KIND_INDETERMINATE: &str = "indeterminate";
pub const KINDS: [&str; 5] = [
    KIND_CHANGED,
    KIND_ADDED,
    KIND_REMOVED,
    KIND_COSMETIC,
    KIND_INDETERMINATE,
];

pub struct Entry {
    pub path: String,
    pub kind: &'static str,
    pub left: Option<Canonical>,
    pub right: Option<Canonical>,
    pub reason: JsonValue,
    pub class: &'static str,
    pub subclass: String,
    pub guess: bool,
}

fn kind_of(name: &str) -> Option<&'static str> {
    KINDS.iter().copied().find(|k| *k == name)
}

fn class_order(class: &str) -> usize {
    ALL_CLASSES.iter().position(|c| *c == class).unwrap_or(0)
}

pub fn last_segment(path: &str) -> &str {
    match path.rfind('/') {
        None => path,
        Some(index) => &path[index + 1..],
    }
}

pub fn normalize_entry(raw: &JsonValue, index: usize) -> Result<Entry, OrganError> {
    if raw.as_object().is_none() {
        return Err(OrganError::value_error(format!(
            "entries[{}] 必须是对象",
            index
        )));
    }
    let path = match raw.get("path").and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => {
            return Err(OrganError::value_error(format!(
                "entries[{}].path 必须是字符串",
                index
            )))
        }
    };
    let kind_raw = raw.get("kind").and_then(|v| v.as_str());
    let kind = match kind_raw.and_then(kind_of) {
        Some(k) => k,
        None => {
            return Err(OrganError::value_error(format!(
                "entries[{}].kind 必须是 {}",
                index,
                KINDS.join("/")
            )))
        }
    };
    let mut declared_kind = kind;
    let mut reason = JsonValue::str("");
    let mut left: Option<Canonical> = None;
    let mut right: Option<Canonical> = None;
    if kind == KIND_INDETERMINATE {
        reason = match raw.get("reason") {
            Some(v) if v.truthy() => v.clone(),
            _ => JsonValue::str(value::REASON_UNKNOWN_FAMILY),
        };
    } else {
        let attempt = (|| -> Result<(), EvalErr> {
            if let Some(l) = raw.get("left") {
                if !l.is_null() {
                    left = Some(value::canonicalize(l)?);
                }
            }
            if let Some(r) = raw.get("right") {
                if !r.is_null() {
                    right = Some(value::canonicalize(r)?);
                }
            }
            Ok(())
        })();
        match attempt {
            Ok(()) => {}
            Err(EvalErr::Indeterminate(node_reason)) => {
                declared_kind = KIND_INDETERMINATE;
                reason = node_reason;
            }
            Err(EvalErr::Value(err)) => return Err(err),
        }
    }
    Ok(Entry {
        path,
        kind: declared_kind,
        left,
        right,
        reason,
        class: "",
        subclass: String::new(),
        guess: false,
    })
}

fn compare_frac(a: &Option<value::Frac>, b: &Option<value::Frac>) -> Option<Ordering> {
    match (a, b) {
        (Some(x), Some(y)) => Some(value::frac_cmp(x, y)),
        _ => None,
    }
}

fn shrank(left: &Option<Canonical>, right: &Option<Canonical>) -> bool {
    let (l, r) = match (left, right) {
        (Some(l), Some(r)) => (l, r),
        _ => return false,
    };
    if l.family != r.family || l.rat.is_none() || r.rat.is_none() {
        return false;
    }
    compare_frac(&r.rat, &l.rat) == Some(Ordering::Less)
}

fn grew(left: &Option<Canonical>, right: &Option<Canonical>) -> bool {
    let (l, r) = match (left, right) {
        (Some(l), Some(r)) => (l, r),
        _ => return false,
    };
    if l.family == value::FAMILY_DURATION && r.family == value::FAMILY_DURATION {
        return compare_frac(&r.ns, &l.ns) == Some(Ordering::Greater);
    }
    if l.family != r.family || l.rat.is_none() || r.rat.is_none() {
        return false;
    }
    compare_frac(&r.rat, &l.rat) == Some(Ordering::Greater)
}

pub fn is_exposure_path(path: &str) -> bool {
    if path.contains("/protocol") {
        return false;
    }
    if path == "/spec/type" {
        return true;
    }
    [
        "/ports",
        "/serviceType",
        "/selector",
        "/ingress",
        "/rules",
        "/host",
        "/http/paths",
    ]
    .iter()
    .any(|marker| path.contains(marker))
}

pub fn is_config_path(path: &str) -> bool {
    [
        "/env",
        "/data",
        "/stringData",
        "/envFrom",
        "/configMap",
        "/secret",
    ]
    .iter()
    .any(|marker| path.contains(marker))
}

fn tag_of(canonical: &Option<Canonical>) -> String {
    let canonical = match canonical {
        None => return String::new(),
        Some(c) => c,
    };
    let text = canonical.text.clone();
    match text.rfind(':') {
        Some(index) if text.contains('/') => text[index + 1..].to_string(),
        _ => text,
    }
}

/// \`\`^\d+\.\d+\.\d+$\`\` (Python \`$\` also matches before a final newline).
fn parse_semver(text: &str) -> Option<(String, String, String)> {
    let candidate = if let Some(stripped) = text.strip_suffix('\n') {
        stripped
    } else {
        text
    };
    let parts: Vec<&str> = candidate.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut normalized = Vec::new();
    for part in parts {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let trimmed = part.trim_start_matches('0');
        normalized.push(if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        });
    }
    Some((
        normalized[0].clone(),
        normalized[1].clone(),
        normalized[2].clone(),
    ))
}

fn semver_bump(left: &Option<Canonical>, right: &Option<Canonical>) -> String {
    let left_parts = parse_semver(&tag_of(left));
    let right_parts = parse_semver(&tag_of(right));
    let (l, r) = match (left_parts, right_parts) {
        (Some(l), Some(r)) => (l, r),
        _ => return "non-semver".to_string(),
    };
    if l.0 != r.0 {
        return "major".to_string();
    }
    if l.1 != r.1 {
        return "minor".to_string();
    }
    if l.2 != r.2 {
        return "patch".to_string();
    }
    "patch".to_string()
}

fn classify_entry(entry: &Entry) -> (&'static str, String, bool) {
    let kind = entry.kind;
    if kind == KIND_INDETERMINATE {
        return (COSMETIC, String::new(), false);
    }
    if kind == KIND_COSMETIC {
        return (COSMETIC, String::new(), false);
    }
    let path = entry.path.as_str();
    let base = last_segment(path);
    let left = &entry.left;
    let right = &entry.right;

    if base == "image" && kind == KIND_CHANGED {
        return (IMAGE_CHANGE, semver_bump(left, right), false);
    }

    if (path.contains("/resources/limits") || path.contains("/resources/requests"))
        && kind == KIND_CHANGED
    {
        return if shrank(left, right) {
            (RESOURCE_SHRINK, String::new(), false)
        } else {
            (CONFIG_CHANGE, String::new(), false)
        };
    }
    if base == "replicas" && kind == KIND_CHANGED {
        return if shrank(left, right) {
            (RESOURCE_SHRINK, String::new(), false)
        } else {
            (CONFIG_CHANGE, String::new(), false)
        };
    }

    if base == "maxUnavailable" && kind == KIND_CHANGED && grew(left, right) {
        return (DEPLOY_SHRINK, String::new(), false);
    }
    if base == "minReadySeconds" && kind == KIND_CHANGED && grew(left, right) {
        return (DEPLOY_SHRINK, String::new(), false);
    }

    if is_exposure_path(path)
        && (kind == KIND_CHANGED || kind == KIND_ADDED || kind == KIND_REMOVED)
    {
        return (EXPOSURE, String::new(), false);
    }

    if is_config_path(path) {
        return (CONFIG_CHANGE, String::new(), false);
    }

    if kind == KIND_CHANGED && left.is_some() && right.is_some() {
        let l = left.as_ref().unwrap();
        let r = right.as_ref().unwrap();
        if value::compare(l, r) {
            return (COSMETIC, String::new(), false);
        }
    }

    (CONFIG_CHANGE, String::new(), true)
}

pub struct Summary {
    pub total: i64,
    pub by_class: Vec<(&'static str, i64)>,
    pub behavioral: i64,
    pub cosmetic: i64,
    pub indeterminate: i64,
}

impl Summary {
    pub fn count_of(&self, class: &str) -> i64 {
        self.by_class
            .iter()
            .find(|(k, _)| *k == class)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    }
    pub fn to_json(&self) -> JsonValue {
        let pairs: Vec<(String, JsonValue)> = self
            .by_class
            .iter()
            .map(|(k, v)| (k.to_string(), JsonValue::Int(*v)))
            .collect();
        JsonValue::obj_owned(vec![
            ("total".to_string(), JsonValue::Int(self.total)),
            ("by_class".to_string(), JsonValue::obj_owned(pairs)),
            ("behavioral".to_string(), JsonValue::Int(self.behavioral)),
            ("cosmetic".to_string(), JsonValue::Int(self.cosmetic)),
            (
                "indeterminate".to_string(),
                JsonValue::Int(self.indeterminate),
            ),
        ])
    }
}

pub struct Classified {
    pub entries: Vec<Entry>,
    pub summary: Summary,
}

pub fn summarize(entries: &[Entry]) -> Summary {
    let mut summary = Summary {
        total: entries.len() as i64,
        by_class: ALL_CLASSES.iter().map(|c| (*c, 0i64)).collect(),
        behavioral: 0,
        cosmetic: 0,
        indeterminate: 0,
    };
    for entry in entries {
        if entry.kind == KIND_INDETERMINATE {
            summary.indeterminate += 1;
            continue;
        }
        if let Some(slot) = summary.by_class.iter_mut().find(|(k, _)| *k == entry.class) {
            slot.1 += 1;
        }
        if BEHAVIORAL.contains(&entry.class) {
            summary.behavioral += 1;
        } else {
            summary.cosmetic += 1;
        }
    }
    summary
}

pub fn apply(mut entries: Vec<Entry>) -> Classified {
    for entry in entries.iter_mut() {
        let (class, subclass, guess) = classify_entry(entry);
        entry.class = class;
        entry.subclass = subclass;
        entry.guess = guess;
    }
    entries.sort_by(|a, b| {
        let ka = (class_order(a.class), a.path.as_str());
        let kb = (class_order(b.class), b.path.as_str());
        ka.cmp(&kb)
    });
    let summary = summarize(&entries);
    Classified { entries, summary }
}

pub fn gate(summary: &Summary, fail_on: &[String], allow_indeterminate: bool) -> (bool, String) {
    if summary.indeterminate > 0 && !allow_indeterminate {
        return (true, "indeterminate".to_string());
    }
    if fail_on.is_empty() {
        if summary.behavioral > 0 {
            return (true, "behavioral".to_string());
        }
        return (false, String::new());
    }
    for name in fail_on {
        if summary.count_of(name) > 0 {
            return (true, name.clone());
        }
    }
    (false, String::new())
}

/// \`_unique_paths\`: duplicate paths get \`#1\`, \`#2\`, ... suffixes.
pub fn unique_paths(entries: &[Entry]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for entry in entries {
        *counts.entry(entry.path.as_str()).or_insert(0) += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry.path.as_str();
        if counts.get(path).copied().unwrap_or(0) > 1 {
            let index = seen.get(path).copied().unwrap_or(0) + 1;
            seen.insert(path, index);
            paths.push(format!("{}#{}", path, index));
        } else {
            paths.push(path.to_string());
        }
    }
    paths
}
