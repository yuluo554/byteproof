//! R2 acceptance object contract layer (port of `byteproof/pack/contract.py`).
//!
//! Two failure classes:
//! * `InputInvalid`  — missing keys, wrong types (exit 2);
//! * `ContractBreach` — const/enum/pattern violations, identity/state closure (exit 3).

use super::jsonx::{as_pyint, canonical_json, py_eq, IntVal};
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;

pub const MANIFEST_SCHEMA: &str = "byteproof.r2.manifest/1";
pub const PROFILE_SCHEMA: &str = "byteproof.r2.profile/1";
pub const RECEIPT_SCHEMA: &str = "byteproof.r2.receipt/1";
pub const VERIFY_SCHEMA: &str = "byteproof.r2.verify/1";

pub const KINDS: [&str; 4] = ["manifest", "profile", "receipt", "verify"];
pub const STAGING_DIR: &str = ".staging";

pub const FORMATS: [&str; 4] = ["wheel", "zip", "tar", "tar.gz"];
pub const STATUSES: [&str; 3] = ["accepted", "rejected", "incomplete"];
pub const SEVERITIES: [&str; 3] = ["error", "warn", "info"];
pub const ENTRY_STATUSES: [&str; 4] = ["checked", "missing", "hash_mismatch", "not_checked"];
pub const AUDITOR_STATUSES: [&str; 5] = [
    "checked",
    "not_checked",
    "missing_reader",
    "failed",
    "not_required",
];
pub const AGREEMENTS: [&str; 3] = ["same", "different", "not_compared"];
pub const SIDES: [&str; 2] = ["sender", "receiver"];
pub const MANIFEST_STATUSES: [&str; 2] = ["complete", "incomplete"];
pub const ENTRY_KINDS: [&str; 3] = ["file", "dir", "symlink"];
pub const BLOCKING_REASONS: [&str; 4] = [
    "error_finding",
    "required_entry_missing",
    "required_entry_hash_mismatch",
    "required_auditor_failed",
];
pub const INCOMPLETE_REASONS: [&str; 10] = [
    "manifest_incomplete",
    "reader_missing",
    "required_entry_missing",
    "required_entry_hash_mismatch",
    "required_entry_unchecked",
    "required_auditor_unchecked",
    "required_auditor_missing_reader",
    "required_auditor_failed",
    "unsupported_region",
    "budget_exceeded",
];
pub const DIVERGENCE_KINDS: [&str; 6] = [
    "artifact_sha256",
    "entry_hash",
    "coverage",
    "finding",
    "status",
    "field",
];
pub const COMPARISONS: [&str; 5] = [
    "match",
    "mismatch",
    "incomplete",
    "invalid_input",
    "contract_breach",
];
pub const RECOMPUTE_SOURCE: &str = "artifact+profile";
pub const INTEGRITY_SCOPE: &str = "artifact_and_inputs";
pub const METADATA_FACT_KEYS: [&str; 17] = [
    "zip.mtime",
    "zip.external_attr",
    "zip.create_system",
    "tar.mtime",
    "tar.uid",
    "tar.gid",
    "tar.uname",
    "tar.gname",
    "tar.mode",
    "gzip.mtime",
    "gzip.xfl",
    "gzip.os",
    "raw_header_sha256",
    "elf.comment",
    "elf.producer",
    "elf.build_id",
    "elf.comp_dir",
];
pub const METADATA_CLASSES: [&str; 11] = [
    "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10", "T11",
];

pub const MANIFEST_REQUIRED: [&str; 9] = [
    "schema",
    "delivery_id",
    "real_artifact",
    "derived_from",
    "artifact",
    "reader",
    "format_facts",
    "coverage",
    "entries",
];
pub const PROFILE_REQUIRED: [&str; 7] = [
    "schema",
    "delivery_id",
    "policy",
    "scope",
    "allowances",
    "coverage_policy",
    "budget",
];
pub const RECEIPT_REQUIRED: [&str; 12] = [
    "schema",
    "delivery_id",
    "status",
    "identity",
    "parties",
    "party",
    "coverage",
    "findings",
    "result",
    "receipt_digest",
    "comparison",
    "exit_code",
];
pub const VERIFY_REQUIRED: [&str; 11] = [
    "schema",
    "delivery_id",
    "verifier",
    "artifact",
    "profile_ref",
    "receipt_ref",
    "reread",
    "recompute",
    "integrity",
    "comparison",
    "exit_code",
];

pub fn comparison_exit(state: &str) -> Option<i32> {
    match state {
        "match" => Some(0),
        "mismatch" => Some(1),
        "incomplete" => Some(1),
        "invalid_input" => Some(2),
        "contract_breach" => Some(3),
        _ => None,
    }
}

// --------------------------------------------------------------------- errors
pub fn input(message: impl Into<String>) -> OrganError {
    OrganError::input("InputInvalid", message)
}

pub fn breach(message: impl Into<String>) -> OrganError {
    OrganError::contract("ContractBreach", message)
}

static NULLV: JsonValue = JsonValue::Null;

/// `obj[key]` for an object already validated to contain `key`.
pub fn g<'a>(obj: &'a JsonValue, key: &str) -> &'a JsonValue {
    obj.get(key).unwrap_or(&NULLV)
}

// ---------------------------------------------------------------- validators
pub fn is_sha256(value: &JsonValue) -> bool {
    match value.as_str() {
        Some(s) => {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        None => false,
    }
}

/// `$` in Python regex also matches just before a trailing newline.
fn py_dollar(s: &str, pred: impl Fn(&str) -> bool) -> bool {
    if pred(s) {
        return true;
    }
    match s.strip_suffix('\n') {
        Some(head) => pred(head),
        None => false,
    }
}

fn delivery_id_core(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return false;
    }
    if s.ends_with('.') {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    let reserved = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    for name in reserved {
        if lower == name || lower.starts_with(&format!("{}.", name)) {
            return false;
        }
    }
    true
}

pub fn is_valid_delivery_id(value: &JsonValue) -> bool {
    let s = match value.as_str() {
        Some(s) => s,
        None => return false,
    };
    let n = s.chars().count();
    if !(1..=64).contains(&n) {
        return false;
    }
    py_dollar(s, delivery_id_core)
}

fn entry_path_core(t: &str) -> bool {
    !t.is_empty()
        && !t.starts_with('/')
        && !t.contains(':')
        && !t.contains('\\')
        && !t.contains('\0')
}

pub fn is_valid_entry_path(value: &JsonValue) -> bool {
    let s = match value.as_str() {
        Some(s) => s,
        None => return false,
    };
    let n = s.chars().count();
    if !(1..=1024).contains(&n) {
        return false;
    }
    py_dollar(s, entry_path_core)
}

pub fn file_name_ok(s: &str) -> bool {
    let core = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    };
    py_dollar(s, core)
}

pub fn organ_ok(s: &str) -> bool {
    let core = |t: &str| {
        let mut chars = t.chars();
        match chars.next() {
            Some(c) if c.is_ascii_lowercase() => {
                chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            }
            _ => false,
        }
    };
    py_dollar(s, core)
}

pub fn rule_ok(s: &str) -> bool {
    organ_ok(s)
}

pub fn reader_id_ok(s: &str) -> bool {
    let core = |t: &str| {
        let mut chars = t.chars();
        match chars.next() {
            Some(c) if c.is_ascii_lowercase() => {
                let rest: Vec<char> = chars.collect();
                !rest.is_empty()
                    && rest.iter().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '.' || *c == '-'
                    })
            }
            _ => false,
        }
    };
    py_dollar(s, core)
}

pub fn finding_id_ok(s: &str) -> bool {
    // ^[a-z][a-z0-9-]*:[a-z][a-z0-9-]*@.+$   (`.` does not match newline)
    let core = |t: &str| {
        if t.contains('\n') {
            return false;
        }
        let (organ, rest) = match t.split_once(':') {
            Some(pair) => pair,
            None => return false,
        };
        let (rule, loc) = match rest.split_once('@') {
            Some(pair) => pair,
            None => return false,
        };
        organ_ok(organ) && rule_ok(rule) && !loc.is_empty()
    };
    py_dollar(s, core)
}

pub fn entry_id_ok(s: &str) -> bool {
    // ^(wheel|zip|tar|tar[.]gz):[0-9a-f]{64}!/[^:\\]+$
    let core = |t: &str| {
        let (fmt, rest) = match t.split_once(':') {
            Some(pair) => pair,
            None => return false,
        };
        if !FORMATS.contains(&fmt) {
            return false;
        }
        let (hex, tail) = match rest.split_once("!/") {
            Some(pair) => pair,
            None => return false,
        };
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return false;
        }
        !tail.is_empty() && !tail.contains(':') && !tail.contains('\\')
    };
    py_dollar(s, core)
}

pub fn kind_ok(s: &str) -> bool {
    // ^[a-z][a-z0-9_]*$
    let core = |t: &str| {
        let mut chars = t.chars();
        match chars.next() {
            Some(c) if c.is_ascii_lowercase() => {
                chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            }
            _ => false,
        }
    };
    py_dollar(s, core)
}

/// `OUTPUT_NAME_RE` -> Some((id, kind)).
pub fn output_name(name: &str) -> Option<(String, String)> {
    let core = |t: &str| -> Option<(String, String)> {
        let stem = t.strip_suffix(".json")?;
        for kind in ["manifest", "profile", "receipt", "verify"] {
            if let Some(id) = stem.strip_suffix(&format!(".{}", kind)) {
                let bytes = id.as_bytes();
                if bytes.is_empty() || !bytes[0].is_ascii_alphanumeric() {
                    return None;
                }
                if !bytes[1..]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                {
                    return None;
                }
                return Some((id.to_string(), kind.to_string()));
            }
        }
        None
    };
    if let Some(found) = core(name) {
        return Some(found);
    }
    match name.strip_suffix('\n') {
        Some(head) => core(head),
        None => None,
    }
}

/// `LOCAL_PATH_RE.search(value)`.
pub fn has_local_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if value.starts_with("\\\\") || value.starts_with('/') {
        return true;
    }
    ["/home/", "/Users/", "/tmp/", "/mnt/", "/root/"]
        .iter()
        .any(|marker| value.contains(marker))
}

// --------------------------------------------------------------- basic asserts
pub fn need_keys(obj: &JsonValue, where_: &str, required: &[&str]) -> Result<(), OrganError> {
    let pairs = match obj.as_object() {
        Some(p) => p,
        None => return Err(input(format!("{} 必须是 JSON 对象", where_))),
    };
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|k| !pairs.iter().any(|(key, _)| key == k))
        .collect();
    if !missing.is_empty() {
        return Err(input(format!(
            "{} 缺必填字段：{}",
            where_,
            missing.join(", ")
        )));
    }
    Ok(())
}

pub fn no_extra_keys(obj: &JsonValue, where_: &str, allowed: &[&str]) -> Result<(), OrganError> {
    let pairs = obj.as_object().unwrap_or(&[]);
    let mut extra: Vec<&str> = pairs
        .iter()
        .map(|(k, _)| k.as_str())
        .filter(|k| !allowed.contains(k))
        .collect();
    extra.sort_unstable();
    extra.dedup();
    if !extra.is_empty() {
        return Err(breach(format!(
            "{} 含未声明字段：{}",
            where_,
            extra.join(", ")
        )));
    }
    Ok(())
}

pub fn need_object<'a>(value: &'a JsonValue, where_: &str) -> Result<&'a JsonValue, OrganError> {
    if value.as_object().is_none() {
        return Err(breach(format!("{} 必须是 JSON 对象", where_)));
    }
    Ok(value)
}

pub fn need_list<'a>(
    value: &'a JsonValue,
    where_: &str,
    minimum: usize,
) -> Result<&'a [JsonValue], OrganError> {
    let items = match value.as_array() {
        Some(a) => a,
        None => return Err(breach(format!("{} 必须是数组", where_))),
    };
    if items.len() < minimum {
        return Err(breach(format!("{} 至少需要 {} 项", where_, minimum)));
    }
    Ok(items)
}

pub fn need_str<'a>(
    value: &'a JsonValue,
    where_: &str,
    minimum: usize,
    maximum: usize,
) -> Result<&'a str, OrganError> {
    let s = match value.as_str() {
        Some(s) => s,
        None => return Err(breach(format!("{} 必须是字符串", where_))),
    };
    let n = s.chars().count();
    if !(minimum <= n && n <= maximum) {
        return Err(breach(format!(
            "{} 长度必须是 {}–{}（实际 {}）",
            where_, minimum, maximum, n
        )));
    }
    Ok(s)
}

pub fn need_int(value: &JsonValue, where_: &str, minimum: i64) -> Result<IntVal, OrganError> {
    let number = match as_pyint(value) {
        Some(n) => n,
        None => return Err(breach(format!("{} 必须是整数", where_))),
    };
    if number.cmp_val(&IntVal::from_i64(minimum)) == Ordering::Less {
        return Err(breach(format!(
            "{} 不得小于 {}（实际 {}）",
            where_,
            minimum,
            number.to_py_string()
        )));
    }
    Ok(number)
}

pub fn need_enum(value: &JsonValue, where_: &str, allowed: &[&str]) -> Result<String, OrganError> {
    match value.as_str() {
        Some(s) if allowed.contains(&s) => Ok(s.to_string()),
        _ => Err(breach(format!(
            "{} 取值非法：{}（允许 {}）",
            where_,
            value.py_repr(),
            allowed.join("/")
        ))),
    }
}

pub fn need_const(value: &JsonValue, where_: &str, expected: &JsonValue) -> Result<(), OrganError> {
    if !py_eq(value, expected) {
        return Err(breach(format!(
            "{} 必须是 {}（实际 {}）",
            where_,
            expected.py_repr(),
            value.py_repr()
        )));
    }
    Ok(())
}

pub fn need_sha(value: &JsonValue, where_: &str) -> Result<(), OrganError> {
    if !is_sha256(value) {
        return Err(breach(format!(
            "{} 必须是 64 位小写十六进制 sha256（实际 {}）",
            where_,
            value.py_repr()
        )));
    }
    Ok(())
}

pub fn need_delivery_id(value: &JsonValue, where_: &str) -> Result<(), OrganError> {
    if !is_valid_delivery_id(value) {
        return Err(breach(format!(
            "{} 不是合法 delivery_id（1–64 位 [A-Za-z0-9._-]，不得含冒号，不得是 Windows 保留设备名 CON/PRN/AUX/NUL/COM1-9/LPT1-9 及其扩展名形态）：{}",
            where_,
            value.py_repr()
        )));
    }
    Ok(())
}

pub fn assert_no_local_path(value: &str, where_: &str) -> Result<(), OrganError> {
    if has_local_path(value) {
        return Err(breach(format!(
            "{} 含本机绝对路径形态，应写仓内相对身份/标签：{}",
            where_,
            organ_core::json::py_repr_str(value)
        )));
    }
    Ok(())
}

fn has_duplicates(items: &[JsonValue]) -> bool {
    let mut keys: Vec<String> = items.iter().map(canonical_json).collect();
    let total = keys.len();
    keys.sort();
    keys.dedup();
    keys.len() != total
}

// ---------------------------------------------------------- artifact-manifest
pub fn validate_manifest(manifest: &JsonValue) -> Result<(), OrganError> {
    need_keys(manifest, "manifest", &MANIFEST_REQUIRED)?;
    no_extra_keys(manifest, "manifest", &MANIFEST_REQUIRED)?;
    need_const(
        g(manifest, "schema"),
        "manifest.schema",
        &JsonValue::str(MANIFEST_SCHEMA),
    )?;
    need_delivery_id(g(manifest, "delivery_id"), "manifest.delivery_id")?;
    let real = g(manifest, "real_artifact");
    if real.as_bool().is_none() {
        return Err(breach("manifest.real_artifact 必须是布尔"));
    }
    need_const(real, "manifest.real_artifact", &JsonValue::Bool(true))?;

    let derived = need_object(g(manifest, "derived_from"), "manifest.derived_from")?;
    let df_keys = ["source", "build_command", "wheel_filename"];
    need_keys(derived, "manifest.derived_from", &df_keys)?;
    no_extra_keys(derived, "manifest.derived_from", &df_keys)?;
    need_str(g(derived, "source"), "manifest.derived_from.source", 1, 400)?;
    need_str(
        g(derived, "build_command"),
        "manifest.derived_from.build_command",
        1,
        400,
    )?;
    let wheel_name = need_str(
        g(derived, "wheel_filename"),
        "manifest.derived_from.wheel_filename",
        1,
        255,
    )?;
    if !file_name_ok(wheel_name) {
        return Err(breach(
            "manifest.derived_from.wheel_filename 不得含路径分隔符或盘符冒号",
        ));
    }
    for key in df_keys {
        let text = py_str(g(derived, key));
        assert_no_local_path(&text, &format!("manifest.derived_from.{}", key))?;
    }

    let artifact = need_object(g(manifest, "artifact"), "manifest.artifact")?;
    let art_keys = ["filename", "format", "size_bytes", "sha256"];
    need_keys(artifact, "manifest.artifact", &art_keys)?;
    no_extra_keys(artifact, "manifest.artifact", &art_keys)?;
    let art_name = need_str(
        g(artifact, "filename"),
        "manifest.artifact.filename",
        1,
        255,
    )?;
    if !file_name_ok(art_name) {
        return Err(breach("manifest.artifact.filename 不得含路径分隔符"));
    }
    need_enum(g(artifact, "format"), "manifest.artifact.format", &FORMATS)?;
    need_int(g(artifact, "size_bytes"), "manifest.artifact.size_bytes", 1)?;
    need_sha(g(artifact, "sha256"), "manifest.artifact.sha256")?;

    let reader = need_object(g(manifest, "reader"), "manifest.reader")?;
    let reader_keys = [
        "id",
        "version",
        "implementation",
        "mode",
        "artifact_sha256_before",
        "artifact_sha256_after",
        "artifact_unchanged",
    ];
    need_keys(reader, "manifest.reader", &reader_keys)?;
    no_extra_keys(reader, "manifest.reader", &reader_keys)?;
    let reader_id = g(reader, "id");
    match reader_id.as_str() {
        Some(s) if reader_id_ok(s) => {}
        _ => {
            return Err(breach(format!(
                "manifest.reader.id 非法：{}",
                reader_id.py_repr()
            )))
        }
    }
    need_str(g(reader, "version"), "manifest.reader.version", 1, 80)?;
    need_str(
        g(reader, "implementation"),
        "manifest.reader.implementation",
        1,
        80,
    )?;
    need_const(
        g(reader, "mode"),
        "manifest.reader.mode",
        &JsonValue::str("read-only"),
    )?;
    need_sha(
        g(reader, "artifact_sha256_before"),
        "manifest.reader.artifact_sha256_before",
    )?;
    need_sha(
        g(reader, "artifact_sha256_after"),
        "manifest.reader.artifact_sha256_after",
    )?;
    need_const(
        g(reader, "artifact_unchanged"),
        "manifest.reader.artifact_unchanged",
        &JsonValue::Bool(true),
    )?;
    let art_sha = g(artifact, "sha256");
    for key in ["artifact_sha256_before", "artifact_sha256_after"] {
        let rv = g(reader, key);
        if !py_eq(rv, art_sha) {
            return Err(breach(format!(
                "manifest.reader.{} 必须等于 artifact.sha256（读取器只读门）：{} != {}",
                key,
                py_str(rv),
                py_str(art_sha)
            )));
        }
    }

    let facts = need_object(g(manifest, "format_facts"), "manifest.format_facts")?;
    if facts.as_object().map(|p| p.is_empty()).unwrap_or(true) {
        return Err(breach("manifest.format_facts 不得为空"));
    }

    let coverage = need_object(g(manifest, "coverage"), "manifest.coverage")?;
    let cov_keys = [
        "status",
        "entries_total",
        "entries_read",
        "uncompressed_bytes_read",
        "unread_regions",
        "unsupported",
        "limits",
    ];
    need_keys(coverage, "manifest.coverage", &cov_keys)?;
    no_extra_keys(coverage, "manifest.coverage", &cov_keys)?;
    need_enum(
        g(coverage, "status"),
        "manifest.coverage.status",
        &MANIFEST_STATUSES,
    )?;
    let total = need_int(
        g(coverage, "entries_total"),
        "manifest.coverage.entries_total",
        0,
    )?;
    let read = need_int(
        g(coverage, "entries_read"),
        "manifest.coverage.entries_read",
        0,
    )?;
    need_int(
        g(coverage, "uncompressed_bytes_read"),
        "manifest.coverage.uncompressed_bytes_read",
        0,
    )?;
    if read.cmp_val(&total) == Ordering::Greater {
        return Err(breach(format!(
            "manifest.coverage.entries_read 不得大于 entries_total（{} > {}）",
            read.to_py_string(),
            total.to_py_string()
        )));
    }
    let unread = need_list(
        g(coverage, "unread_regions"),
        "manifest.coverage.unread_regions",
        0,
    )?;
    let unsupported = need_list(
        g(coverage, "unsupported"),
        "manifest.coverage.unsupported",
        0,
    )?;
    for (label, regions) in [("unread_regions", unread), ("unsupported", unsupported)] {
        for (index, region) in regions.iter().enumerate() {
            let where_ = format!("manifest.coverage.{}[{}]", label, index);
            need_object(region, &where_)?;
            need_keys(region, &where_, &["kind"])?;
            let kind = g(region, "kind");
            match kind.as_str() {
                Some(s) if kind_ok(s) => {}
                _ => return Err(breach(format!("{}.kind 非法：{}", where_, kind.py_repr()))),
            }
            if region.contains_key("path") {
                need_str(g(region, "path"), &format!("{}.path", where_), 1, 1024)?;
            }
        }
    }
    let limits = need_object(g(coverage, "limits"), "manifest.coverage.limits")?;
    let limit_keys = ["max_entries", "max_entry_bytes", "max_total_bytes"];
    need_keys(limits, "manifest.coverage.limits", &limit_keys)?;
    no_extra_keys(limits, "manifest.coverage.limits", &limit_keys)?;
    for key in limit_keys {
        need_int(
            g(limits, key),
            &format!("manifest.coverage.limits.{}", key),
            1,
        )?;
    }

    let cov_status = g(coverage, "status").as_str().unwrap_or("");
    if cov_status == "complete" {
        if read.cmp_val(&total) != Ordering::Equal {
            return Err(breach(format!(
                "manifest.coverage.status=complete 但 entries_read != entries_total（{} != {}）",
                read.to_py_string(),
                total.to_py_string()
            )));
        }
        if !unread.is_empty() || !unsupported.is_empty() {
            return Err(breach(
                "manifest.coverage.status=complete 但仍有 unread_regions/unsupported",
            ));
        }
    } else if !(!unread.is_empty()
        || !unsupported.is_empty()
        || read.cmp_val(&total) == Ordering::Less)
    {
        return Err(breach(
            "manifest.coverage.status=incomplete 却没有任何未读/不支持区域或条目缺口",
        ));
    }
    let fmt = g(artifact, "format").as_str().unwrap_or("");
    if fmt == "wheel" && cov_status == "complete" {
        if facts.get("wheel.record_verified").and_then(|v| v.as_bool()) != Some(true) {
            return Err(breach(
                "wheel + coverage=complete 必须 wheel.record_verified=true",
            ));
        }
        if let Some(mismatches) = facts.get("wheel.record_mismatches") {
            if mismatches.truthy() {
                return Err(breach(
                    "wheel + coverage=complete 必须 wheel.record_mismatches=[]",
                ));
            }
        }
    }

    let entries = need_list(g(manifest, "entries"), "manifest.entries", 1)?;
    if read.to_i64() != Some(entries.len() as i64) {
        return Err(breach(format!(
            "manifest.entries 条数必须等于 coverage.entries_read（{} != {}）",
            entries.len(),
            read.to_py_string()
        )));
    }
    let mut previous: Option<Vec<u8>> = None;
    let mut seen_paths: Vec<String> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let where_ = format!("manifest.entries[{}]", index);
        let entry_keys = ["id", "path", "kind", "size_bytes", "sha256", "facts"];
        need_keys(entry, &where_, &entry_keys)?;
        no_extra_keys(entry, &where_, &entry_keys)?;
        let path_val = g(entry, "path");
        if !is_valid_entry_path(path_val) {
            return Err(breach(format!(
                "{}.path 非法（须为归档内相对路径、正斜杠、无冒号/反斜杠）：{}",
                where_,
                path_val.py_repr()
            )));
        }
        let path = path_val.as_str().unwrap_or("");
        if seen_paths.iter().any(|p| p == path) {
            return Err(breach(format!("{}.path 重复：{}", where_, path)));
        }
        seen_paths.push(path.to_string());
        let encoded = path.as_bytes().to_vec();
        if let Some(prev) = &previous {
            if prev.as_slice() >= encoded.as_slice() {
                return Err(breach(format!(
                    "manifest.entries 必须按 path 的 UTF-8 字节序严格递增：{}",
                    where_
                )));
            }
        }
        previous = Some(encoded);
        need_enum(g(entry, "kind"), &format!("{}.kind", where_), &ENTRY_KINDS)?;
        need_int(g(entry, "size_bytes"), &format!("{}.size_bytes", where_), 0)?;
        need_sha(g(entry, "sha256"), &format!("{}.sha256", where_))?;
        let entry_facts = need_object(g(entry, "facts"), &format!("{}.facts", where_))?;
        let pairs = entry_facts.as_object().unwrap_or(&[]);
        if pairs.is_empty() {
            return Err(breach(format!("{}.facts 不得为空", where_)));
        }
        for (key, value) in pairs {
            if key.is_empty() {
                return Err(breach(format!("{}.facts 的键必须是非空字符串", where_)));
            }
            let allowed = matches!(
                value,
                JsonValue::Str(_)
                    | JsonValue::Int(_)
                    | JsonValue::BigInt(_)
                    | JsonValue::Bool(_)
                    | JsonValue::Null
            );
            if !allowed {
                return Err(breach(format!(
                    "{}.facts[{}] 只允许字符串/整数/布尔/null",
                    where_, key
                )));
            }
        }
        let id_val = g(entry, "id");
        match id_val.as_str() {
            Some(s) if entry_id_ok(s) => {}
            _ => return Err(breach(format!("{}.id 非法：{}", where_, id_val.py_repr()))),
        }
        let id_text = id_val.as_str().unwrap_or("");
        let expected_id = format!("{}:{}!/{}", fmt, art_sha.as_str().unwrap_or(""), path);
        if id_text != expected_id {
            return Err(breach(format!(
                "{}.id 必须等于 {}（实际 {}）",
                where_, expected_id, id_text
            )));
        }
        if seen_ids.iter().any(|x| x == id_text) {
            return Err(breach(format!("{}.id 重复：{}", where_, id_text)));
        }
        seen_ids.push(id_text.to_string());
    }
    Ok(())
}

// ----------------------------------------------------------- acceptance-profile
pub fn validate_profile(profile: &JsonValue) -> Result<(), OrganError> {
    need_keys(profile, "profile", &PROFILE_REQUIRED)?;
    no_extra_keys(profile, "profile", &PROFILE_REQUIRED)?;
    need_const(
        g(profile, "schema"),
        "profile.schema",
        &JsonValue::str(PROFILE_SCHEMA),
    )?;
    need_delivery_id(g(profile, "delivery_id"), "profile.delivery_id")?;

    let policy = need_object(g(profile, "policy"), "profile.policy")?;
    need_keys(policy, "profile.policy", &["id", "version"])?;
    no_extra_keys(policy, "profile.policy", &["id", "version"])?;
    need_const(
        g(policy, "id"),
        "profile.policy.id",
        &JsonValue::str("byteproof.acceptance"),
    )?;
    need_enum(g(policy, "version"), "profile.policy.version", &["1"])?;

    let scope = need_object(g(profile, "scope"), "profile.scope")?;
    let scope_keys = [
        "artifact_format",
        "required_entries",
        "required_auditors",
        "optional_auditors",
    ];
    need_keys(
        scope,
        "profile.scope",
        &["artifact_format", "required_entries", "required_auditors"],
    )?;
    no_extra_keys(scope, "profile.scope", &scope_keys)?;
    need_enum(
        g(scope, "artifact_format"),
        "profile.scope.artifact_format",
        &FORMATS,
    )?;

    let required_entries = need_list(
        g(scope, "required_entries"),
        "profile.scope.required_entries",
        1,
    )?;
    let mut seen_paths: Vec<String> = Vec::new();
    for (index, item) in required_entries.iter().enumerate() {
        let where_ = format!("profile.scope.required_entries[{}]", index);
        need_keys(item, &where_, &["path", "sha256", "reason"])?;
        no_extra_keys(item, &where_, &["path", "sha256", "reason"])?;
        if !is_valid_entry_path(g(item, "path")) {
            return Err(breach(format!(
                "{}.path 非法：{}",
                where_,
                g(item, "path").py_repr()
            )));
        }
        let path = g(item, "path").as_str().unwrap_or("");
        if seen_paths.iter().any(|p| p == path) {
            return Err(breach(format!("{}.path 重复：{}", where_, path)));
        }
        seen_paths.push(path.to_string());
        need_sha(g(item, "sha256"), &format!("{}.sha256", where_))?;
        need_str(g(item, "reason"), &format!("{}.reason", where_), 1, 200)?;
    }

    let required_auditors = need_list(
        g(scope, "required_auditors"),
        "profile.scope.required_auditors",
        1,
    )?;
    let mut seen_organs: Vec<String> = Vec::new();
    for (index, item) in required_auditors.iter().enumerate() {
        let where_ = format!("profile.scope.required_auditors[{}]", index);
        let keys = [
            "organ",
            "version",
            "required",
            "input_adapter",
            "required_checks",
        ];
        need_keys(item, &where_, &keys)?;
        no_extra_keys(item, &where_, &keys)?;
        let organ = g(item, "organ");
        match organ.as_str() {
            Some(s) if organ_ok(s) => {}
            _ => {
                return Err(breach(format!(
                    "{}.organ 非法：{}",
                    where_,
                    organ.py_repr()
                )))
            }
        }
        let organ_text = organ.as_str().unwrap_or("");
        if seen_organs.iter().any(|o| o == organ_text) {
            return Err(breach(format!("{}.organ 重复：{}", where_, organ_text)));
        }
        seen_organs.push(organ_text.to_string());
        need_str(g(item, "version"), &format!("{}.version", where_), 1, 32)?;
        need_const(
            g(item, "required"),
            &format!("{}.required", where_),
            &JsonValue::Bool(true),
        )?;
        need_str(
            g(item, "input_adapter"),
            &format!("{}.input_adapter", where_),
            1,
            80,
        )?;
        let checks = need_list(
            g(item, "required_checks"),
            &format!("{}.required_checks", where_),
            1,
        )?;
        if has_duplicates(checks) {
            return Err(breach(format!("{}.required_checks 不得重复", where_)));
        }
        for check in checks {
            match check.as_str() {
                Some(s) if rule_ok(s) => {}
                _ => {
                    return Err(breach(format!(
                        "{}.required_checks 项非法：{}",
                        where_,
                        check.py_repr()
                    )))
                }
            }
        }
    }

    if scope.contains_key("optional_auditors") {
        let optional = need_list(
            g(scope, "optional_auditors"),
            "profile.scope.optional_auditors",
            0,
        )?;
        for (index, item) in optional.iter().enumerate() {
            let where_ = format!("profile.scope.optional_auditors[{}]", index);
            need_keys(item, &where_, &["organ", "version", "required"])?;
            no_extra_keys(item, &where_, &["organ", "version", "required"])?;
            let organ = g(item, "organ");
            match organ.as_str() {
                Some(s) if organ_ok(s) => {}
                _ => {
                    return Err(breach(format!(
                        "{}.organ 非法：{}",
                        where_,
                        organ.py_repr()
                    )))
                }
            }
            need_str(g(item, "version"), &format!("{}.version", where_), 1, 32)?;
            need_const(
                g(item, "required"),
                &format!("{}.required", where_),
                &JsonValue::Bool(false),
            )?;
        }
    }

    let allowances = need_object(g(profile, "allowances"), "profile.allowances")?;
    let allowance_keys = [
        "metadata_facts",
        "budget",
        "content_hash_change",
        "unknown_entries",
        "unknown_facts",
    ];
    need_keys(allowances, "profile.allowances", &allowance_keys)?;
    no_extra_keys(allowances, "profile.allowances", &allowance_keys)?;
    let metadata = need_list(
        g(allowances, "metadata_facts"),
        "profile.allowances.metadata_facts",
        0,
    )?;
    let mut classes: Vec<String> = Vec::new();
    for (index, item) in metadata.iter().enumerate() {
        let where_ = format!("profile.allowances.metadata_facts[{}]", index);
        need_keys(item, &where_, &["fact", "class"])?;
        no_extra_keys(item, &where_, &["fact", "class"])?;
        need_enum(
            g(item, "fact"),
            &format!("{}.fact", where_),
            &METADATA_FACT_KEYS,
        )?;
        let class = need_enum(
            g(item, "class"),
            &format!("{}.class", where_),
            &METADATA_CLASSES,
        )?;
        if !classes.iter().any(|c| c == &class) {
            classes.push(class);
        }
    }
    let budget = need_list(g(allowances, "budget"), "profile.allowances.budget", 0)?;
    if has_duplicates(budget) {
        return Err(breach("profile.allowances.budget 不得重复"));
    }
    for item in budget {
        need_enum(item, "profile.allowances.budget 项", &METADATA_CLASSES)?;
    }
    let mut missing: Vec<String> = classes
        .iter()
        .filter(|c| !budget.iter().any(|b| b.as_str() == Some(c.as_str())))
        .cloned()
        .collect();
    missing.sort();
    if !missing.is_empty() {
        return Err(breach(format!(
            "profile.allowances.budget 必须覆盖每个 metadata_facts.class，缺：{}",
            missing.join(", ")
        )));
    }
    need_const(
        g(allowances, "content_hash_change"),
        "profile.allowances.content_hash_change",
        &JsonValue::str("never"),
    )?;
    need_const(
        g(allowances, "unknown_entries"),
        "profile.allowances.unknown_entries",
        &JsonValue::str("block"),
    )?;
    need_const(
        g(allowances, "unknown_facts"),
        "profile.allowances.unknown_facts",
        &JsonValue::str("block"),
    )?;

    let coverage_policy = need_object(g(profile, "coverage_policy"), "profile.coverage_policy")?;
    let policy_keys = [
        "required_manifest_coverage",
        "missing_reader",
        "missing_required_entry",
    ];
    need_keys(coverage_policy, "profile.coverage_policy", &policy_keys)?;
    no_extra_keys(coverage_policy, "profile.coverage_policy", &policy_keys)?;
    need_const(
        g(coverage_policy, "required_manifest_coverage"),
        "profile.coverage_policy.required_manifest_coverage",
        &JsonValue::str("complete"),
    )?;
    need_const(
        g(coverage_policy, "missing_reader"),
        "profile.coverage_policy.missing_reader",
        &JsonValue::str("incomplete"),
    )?;
    need_const(
        g(coverage_policy, "missing_required_entry"),
        "profile.coverage_policy.missing_required_entry",
        &JsonValue::str("rejected"),
    )?;

    let budget_block = need_object(g(profile, "budget"), "profile.budget")?;
    let budget_keys = ["max_entries", "max_entry_bytes", "max_total_bytes"];
    need_keys(budget_block, "profile.budget", &budget_keys)?;
    no_extra_keys(budget_block, "profile.budget", &budget_keys)?;
    for key in budget_keys {
        need_int(g(budget_block, key), &format!("profile.budget.{}", key), 1)?;
    }
    Ok(())
}

// ------------------------------------------------------------ digests/canonical
pub fn sha256_of_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

pub fn digest_of(
    identity: &JsonValue,
    coverage: &JsonValue,
    findings: &JsonValue,
    result: &JsonValue,
) -> String {
    let payload = JsonValue::obj(vec![
        ("identity", identity.clone()),
        ("coverage", coverage.clone()),
        ("findings", findings.clone()),
        ("result", result.clone()),
    ]);
    sha256_of_text(&canonical_json(&payload))
}

pub fn receipt_digest(receipt: &JsonValue) -> String {
    digest_of(
        g(receipt, "identity"),
        g(receipt, "coverage"),
        g(receipt, "findings"),
        g(receipt, "result"),
    )
}

pub fn seal_receipt(receipt: &mut JsonValue) -> Result<(), OrganError> {
    let digest = receipt_digest(receipt);
    receipt.set("receipt_digest", JsonValue::str(digest));
    validate_receipt(receipt, true)
}

fn nonzero(v: &IntVal) -> bool {
    v.mag != "0"
}

// ---------------------------------------------------------- acceptance-receipt
pub fn validate_receipt(receipt: &JsonValue, check_digest: bool) -> Result<(), OrganError> {
    need_keys(receipt, "receipt", &RECEIPT_REQUIRED)?;
    no_extra_keys(receipt, "receipt", &RECEIPT_REQUIRED)?;
    need_const(
        g(receipt, "schema"),
        "receipt.schema",
        &JsonValue::str(RECEIPT_SCHEMA),
    )?;
    need_delivery_id(g(receipt, "delivery_id"), "receipt.delivery_id")?;
    need_enum(g(receipt, "status"), "receipt.status", &STATUSES)?;

    let identity = need_object(g(receipt, "identity"), "receipt.identity")?;
    let id_keys = ["artifact", "profile", "manifest"];
    need_keys(identity, "receipt.identity", &id_keys)?;
    no_extra_keys(identity, "receipt.identity", &id_keys)?;
    let artifact = need_object(g(identity, "artifact"), "receipt.identity.artifact")?;
    let art_keys = ["filename", "format", "size_bytes", "sha256"];
    need_keys(artifact, "receipt.identity.artifact", &art_keys)?;
    no_extra_keys(artifact, "receipt.identity.artifact", &art_keys)?;
    need_str(
        g(artifact, "filename"),
        "receipt.identity.artifact.filename",
        1,
        255,
    )?;
    need_enum(
        g(artifact, "format"),
        "receipt.identity.artifact.format",
        &FORMATS,
    )?;
    need_int(
        g(artifact, "size_bytes"),
        "receipt.identity.artifact.size_bytes",
        1,
    )?;
    need_sha(g(artifact, "sha256"), "receipt.identity.artifact.sha256")?;
    for key in ["profile", "manifest"] {
        let where_ = format!("receipt.identity.{}", key);
        let refobj = need_object(g(identity, key), &where_)?;
        let keys: &[&str] = if key == "manifest" {
            &["delivery_id", "sha256", "status"]
        } else {
            &["delivery_id", "sha256"]
        };
        need_keys(refobj, &where_, keys)?;
        no_extra_keys(refobj, &where_, keys)?;
        need_delivery_id(g(refobj, "delivery_id"), &format!("{}.delivery_id", where_))?;
        need_sha(g(refobj, "sha256"), &format!("{}.sha256", where_))?;
        if key == "manifest" {
            need_enum(
                g(refobj, "status"),
                &format!("{}.status", where_),
                &MANIFEST_STATUSES,
            )?;
        }
    }
    let receipt_delivery = g(receipt, "delivery_id");
    if !py_eq(g(g(identity, "profile"), "delivery_id"), receipt_delivery) {
        return Err(breach(
            "receipt.identity.profile.delivery_id 必须等于 receipt.delivery_id",
        ));
    }
    if !py_eq(g(g(identity, "manifest"), "delivery_id"), receipt_delivery) {
        return Err(breach(
            "receipt.identity.manifest.delivery_id 必须等于 receipt.delivery_id",
        ));
    }

    let parties = need_object(g(receipt, "parties"), "receipt.parties")?;
    need_keys(parties, "receipt.parties", &["sender", "receiver"])?;
    no_extra_keys(parties, "receipt.parties", &["sender", "receiver"])?;
    for side in SIDES {
        let where_ = format!("receipt.parties.{}", side);
        let block = need_object(g(parties, side), &where_)?;
        need_keys(block, &where_, &["party_id", "tool"])?;
        no_extra_keys(block, &where_, &["party_id", "tool"])?;
        need_str(g(block, "party_id"), &format!("{}.party_id", where_), 1, 80)?;
        need_str(g(block, "tool"), &format!("{}.tool", where_), 1, 80)?;
    }

    let party = need_object(g(receipt, "party"), "receipt.party")?;
    need_keys(party, "receipt.party", &["side", "party_id", "tool"])?;
    no_extra_keys(party, "receipt.party", &["side", "party_id", "tool"])?;
    let side = need_enum(g(party, "side"), "receipt.party.side", &SIDES)?;
    need_str(g(party, "party_id"), "receipt.party.party_id", 1, 80)?;
    need_str(g(party, "tool"), "receipt.party.tool", 1, 80)?;
    if !py_eq(g(party, "party_id"), g(g(parties, &side), "party_id")) {
        return Err(breach(format!(
            "receipt.party.party_id 必须与本侧 parties.{}.party_id 一致",
            side
        )));
    }

    let coverage = need_object(g(receipt, "coverage"), "receipt.coverage")?;
    let cov_keys = ["manifest_status", "required_entries", "auditors", "summary"];
    need_keys(coverage, "receipt.coverage", &cov_keys)?;
    no_extra_keys(coverage, "receipt.coverage", &cov_keys)?;
    need_enum(
        g(coverage, "manifest_status"),
        "receipt.coverage.manifest_status",
        &MANIFEST_STATUSES,
    )?;
    if !py_eq(
        g(coverage, "manifest_status"),
        g(g(identity, "manifest"), "status"),
    ) {
        return Err(breach(
            "receipt.coverage.manifest_status 必须等于 identity.manifest.status",
        ));
    }

    let entries = need_list(
        g(coverage, "required_entries"),
        "receipt.coverage.required_entries",
        0,
    )?;
    for (index, item) in entries.iter().enumerate() {
        let where_ = format!("receipt.coverage.required_entries[{}]", index);
        let keys = ["path", "expected_sha256", "observed_sha256", "status"];
        need_keys(item, &where_, &keys)?;
        no_extra_keys(item, &where_, &keys)?;
        if !is_valid_entry_path(g(item, "path")) {
            return Err(breach(format!(
                "{}.path 非法：{}",
                where_,
                g(item, "path").py_repr()
            )));
        }
        let expected = g(item, "expected_sha256");
        need_sha(expected, &format!("{}.expected_sha256", where_))?;
        let observed = g(item, "observed_sha256");
        if !observed.is_null() {
            need_sha(observed, &format!("{}.observed_sha256", where_))?;
        }
        let status = need_enum(
            g(item, "status"),
            &format!("{}.status", where_),
            &ENTRY_STATUSES,
        )?;
        match status.as_str() {
            "checked" if !py_eq(observed, expected) => {
                return Err(breach(format!(
                    "{}.status=checked 但 observed != expected",
                    where_
                )));
            }
            "missing" if !observed.is_null() => {
                return Err(breach(format!(
                    "{}.status=missing 但 observed_sha256 非 null",
                    where_
                )));
            }
            "hash_mismatch" if observed.is_null() || py_eq(observed, expected) => {
                return Err(breach(format!(
                    "{}.status=hash_mismatch 但 observed 为空或等于 expected",
                    where_
                )));
            }
            "not_checked" if !observed.is_null() => {
                return Err(breach(format!(
                    "{}.status=not_checked 但 observed_sha256 非 null",
                    where_
                )));
            }
            _ => {}
        }
    }

    let auditors = need_list(g(coverage, "auditors"), "receipt.coverage.auditors", 0)?;
    for (index, item) in auditors.iter().enumerate() {
        let where_ = format!("receipt.coverage.auditors[{}]", index);
        let keys = ["organ", "version", "required", "status", "records", "notes"];
        need_keys(item, &where_, &keys)?;
        no_extra_keys(item, &where_, &keys)?;
        let organ = g(item, "organ");
        match organ.as_str() {
            Some(s) if organ_ok(s) => {}
            _ => {
                return Err(breach(format!(
                    "{}.organ 非法：{}",
                    where_,
                    organ.py_repr()
                )))
            }
        }
        need_str(g(item, "version"), &format!("{}.version", where_), 1, 32)?;
        if g(item, "required").as_bool().is_none() {
            return Err(breach(format!("{}.required 必须是布尔", where_)));
        }
        let status = need_enum(
            g(item, "status"),
            &format!("{}.status", where_),
            &AUDITOR_STATUSES,
        )?;
        need_int(g(item, "records"), &format!("{}.records", where_), 0)?;
        let notes = need_list(g(item, "notes"), &format!("{}.notes", where_), 0)?;
        for note in notes {
            need_str(note, &format!("{}.notes 项", where_), 1, 400)?;
        }
        if status == "not_required" && g(item, "required").as_bool() == Some(true) {
            return Err(breach(format!(
                "{}.status=not_required 但 required=true",
                where_
            )));
        }
    }
    let required_auditor_total = auditors
        .iter()
        .filter(|item| g(item, "required").as_bool() == Some(true))
        .count();
    let checked_auditors = auditors
        .iter()
        .filter(|item| {
            g(item, "required").as_bool() == Some(true)
                && g(item, "status").as_str() == Some("checked")
        })
        .count();

    let summary = need_object(g(coverage, "summary"), "receipt.coverage.summary")?;
    let summary_keys = [
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    ];
    need_keys(summary, "receipt.coverage.summary", &summary_keys)?;
    no_extra_keys(summary, "receipt.coverage.summary", &summary_keys)?;
    let mut values: Vec<IntVal> = Vec::new();
    for key in &summary_keys[..4] {
        values.push(need_int(
            g(summary, key),
            &format!("receipt.coverage.summary.{}", key),
            0,
        )?);
    }
    need_enum(
        g(summary, "status"),
        "receipt.coverage.summary.status",
        &MANIFEST_STATUSES,
    )?;
    if values[1].cmp_val(&values[0]) == Ordering::Greater {
        return Err(breach(
            "receipt.coverage.summary.required_entry_checked 不得大于总数",
        ));
    }
    if values[3].cmp_val(&values[2]) == Ordering::Greater {
        return Err(breach(
            "receipt.coverage.summary.required_auditor_checked 不得大于总数",
        ));
    }
    if values[0].to_i64() != Some(entries.len() as i64) {
        return Err(breach(
            "receipt.coverage.summary.required_entry_total 必须等于 required_entries 条数",
        ));
    }
    if values[2].to_i64() != Some(required_auditor_total as i64) {
        return Err(breach(
            "receipt.coverage.summary.required_auditor_total 必须等于 required=true 的 auditors 条数",
        ));
    }
    let checked_entries = entries
        .iter()
        .filter(|item| g(item, "status").as_str() == Some("checked"))
        .count();
    if values[1].to_i64() != Some(checked_entries as i64) {
        return Err(breach(
            "receipt.coverage.summary.required_entry_checked 与逐项 status 不一致",
        ));
    }
    if values[3].to_i64() != Some(checked_auditors as i64) {
        return Err(breach(
            "receipt.coverage.summary.required_auditor_checked 与逐项 status 不一致",
        ));
    }
    let coverage_complete = g(summary, "status").as_str() == Some("complete")
        && checked_entries == entries.len()
        && checked_auditors == required_auditor_total;
    if coverage_complete && g(coverage, "manifest_status").as_str() != Some("complete") {
        return Err(breach(
            "receipt.coverage.summary.status=complete 但 manifest_status != complete",
        ));
    }

    let findings = need_list(g(receipt, "findings"), "receipt.findings", 0)?;
    let mut seen_findings: Vec<String> = Vec::new();
    let mut error_count = 0usize;
    let mut warn_count = 0usize;
    let mut info_count = 0usize;
    let mut blocking_count = 0usize;
    for (index, finding) in findings.iter().enumerate() {
        let where_ = format!("receipt.findings[{}]", index);
        let keys = [
            "finding_id",
            "organ",
            "rule_id",
            "severity",
            "blocking",
            "location",
            "evidence",
        ];
        need_keys(finding, &where_, &keys)?;
        no_extra_keys(finding, &where_, &keys)?;
        let fid = g(finding, "finding_id");
        match fid.as_str() {
            Some(s) if finding_id_ok(s) => {}
            _ => {
                return Err(breach(format!(
                    "{}.finding_id 非法：{}",
                    where_,
                    fid.py_repr()
                )))
            }
        }
        let fid_text = fid.as_str().unwrap_or("");
        if seen_findings.iter().any(|x| x == fid_text) {
            return Err(breach(format!("{}.finding_id 重复：{}", where_, fid_text)));
        }
        seen_findings.push(fid_text.to_string());
        let organ = g(finding, "organ");
        match organ.as_str() {
            Some(s) if organ_ok(s) => {}
            _ => {
                return Err(breach(format!(
                    "{}.organ 非法：{}",
                    where_,
                    organ.py_repr()
                )))
            }
        }
        let rule = g(finding, "rule_id");
        match rule.as_str() {
            Some(s) if rule_ok(s) => {}
            _ => {
                return Err(breach(format!(
                    "{}.rule_id 非法：{}",
                    where_,
                    rule.py_repr()
                )))
            }
        }
        let severity = need_enum(
            g(finding, "severity"),
            &format!("{}.severity", where_),
            &SEVERITIES,
        )?;
        let blocking = match g(finding, "blocking").as_bool() {
            Some(b) => b,
            None => return Err(breach(format!("{}.blocking 必须是布尔", where_))),
        };
        if severity == "error" && !blocking {
            return Err(breach(format!(
                "{}.severity=error 必须 blocking=true",
                where_
            )));
        }
        if severity != "error" && blocking {
            return Err(breach(format!("{} 只有 error 可以 blocking=true", where_)));
        }
        let location = need_object(g(finding, "location"), &format!("{}.location", where_))?;
        if location.as_object().map(|p| p.is_empty()).unwrap_or(true) {
            return Err(breach(format!(
                "{}.location 至少给出 path/entry_id/field/offset 之一",
                where_
            )));
        }
        no_extra_keys(
            location,
            &format!("{}.location", where_),
            &["path", "entry_id", "field", "offset"],
        )?;
        for key in ["path", "entry_id", "field"] {
            if location.contains_key(key) {
                need_str(
                    g(location, key),
                    &format!("{}.location.{}", where_, key),
                    1,
                    2048,
                )?;
            }
        }
        if location.contains_key("offset") {
            need_int(
                g(location, "offset"),
                &format!("{}.location.offset", where_),
                0,
            )?;
        }
        need_object(g(finding, "evidence"), &format!("{}.evidence", where_))?;
        match severity.as_str() {
            "error" => error_count += 1,
            "warn" => warn_count += 1,
            _ => info_count += 1,
        }
        if blocking {
            blocking_count += 1;
        }
    }

    let result = need_object(g(receipt, "result"), "receipt.result")?;
    let result_keys = [
        "error_count",
        "warn_count",
        "info_count",
        "blocking_count",
        "blocking_reasons",
        "incomplete_reasons",
        "summary",
    ];
    need_keys(result, "receipt.result", &result_keys)?;
    no_extra_keys(result, "receipt.result", &result_keys)?;
    let error_n = need_int(g(result, "error_count"), "receipt.result.error_count", 0)?;
    let warn_n = need_int(g(result, "warn_count"), "receipt.result.warn_count", 0)?;
    let info_n = need_int(g(result, "info_count"), "receipt.result.info_count", 0)?;
    let blocking_n = need_int(
        g(result, "blocking_count"),
        "receipt.result.blocking_count",
        0,
    )?;
    if error_n.to_i64() != Some(error_count as i64) {
        return Err(breach(
            "receipt.result.error_count 必须等于 findings 里 error 条数",
        ));
    }
    if warn_n.to_i64() != Some(warn_count as i64) {
        return Err(breach(
            "receipt.result.warn_count 必须等于 findings 里 warn 条数",
        ));
    }
    if info_n.to_i64() != Some(info_count as i64) {
        return Err(breach(
            "receipt.result.info_count 必须等于 findings 里 info 条数",
        ));
    }
    if blocking_n.to_i64() != Some(blocking_count as i64) {
        return Err(breach(
            "receipt.result.blocking_count 必须等于 findings 里 blocking=true 条数",
        ));
    }
    let blocking_reasons = need_list(
        g(result, "blocking_reasons"),
        "receipt.result.blocking_reasons",
        0,
    )?;
    if has_duplicates(blocking_reasons) {
        return Err(breach("receipt.result.blocking_reasons 不得重复"));
    }
    for reason in blocking_reasons {
        need_enum(
            reason,
            "receipt.result.blocking_reasons 项",
            &BLOCKING_REASONS,
        )?;
    }
    let incomplete_reasons = need_list(
        g(result, "incomplete_reasons"),
        "receipt.result.incomplete_reasons",
        0,
    )?;
    if has_duplicates(incomplete_reasons) {
        return Err(breach("receipt.result.incomplete_reasons 不得重复"));
    }
    for reason in incomplete_reasons {
        need_enum(
            reason,
            "receipt.result.incomplete_reasons 项",
            &INCOMPLETE_REASONS,
        )?;
    }
    need_str(g(result, "summary"), "receipt.result.summary", 1, 400)?;

    let exit_val = g(receipt, "exit_code");
    let status = g(receipt, "status").as_str().unwrap_or("");
    if status == "accepted" {
        if !incomplete_reasons.is_empty() {
            return Err(breach(
                "receipt.status=accepted 不得带 incomplete_reasons（accepted 与 incomplete 不可并存）",
            ));
        }
        if nonzero(&error_n) || nonzero(&blocking_n) {
            return Err(breach(
                "receipt.status=accepted 不得带 error/blocking（accepted 与 error 不可并存）",
            ));
        }
        if !blocking_reasons.is_empty() {
            return Err(breach("receipt.status=accepted 不得带 blocking_reasons"));
        }
        if !coverage_complete {
            return Err(breach(
                "receipt.status=accepted 要求覆盖矩阵 complete 且全部必需项 checked",
            ));
        }
        if !py_eq(exit_val, &JsonValue::Int(0)) {
            return Err(breach("receipt.status=accepted 必须 exit_code=0"));
        }
    } else if status == "rejected" {
        if !incomplete_reasons.is_empty() {
            return Err(breach(
                "receipt.status=rejected 不得带 incomplete_reasons（两态不可并存）",
            ));
        }
        if !nonzero(&error_n) && blocking_reasons.is_empty() {
            return Err(breach(
                "receipt.status=rejected 必须有 error 或 blocking_reasons",
            ));
        }
        if !py_eq(exit_val, &JsonValue::Int(1)) {
            return Err(breach("receipt.status=rejected 必须 exit_code=1"));
        }
    } else {
        if incomplete_reasons.is_empty() {
            return Err(breach(
                "receipt.status=incomplete 必须有 incomplete_reasons",
            ));
        }
        if !py_eq(exit_val, &JsonValue::Int(1)) {
            return Err(breach("receipt.status=incomplete 必须 exit_code=1"));
        }
    }

    need_sha(g(receipt, "receipt_digest"), "receipt.receipt_digest")?;
    if check_digest
        && !py_eq(
            g(receipt, "receipt_digest"),
            &JsonValue::str(receipt_digest(receipt)),
        )
    {
        return Err(breach(
            "receipt.receipt_digest 与 identity+coverage+findings+result 的规范摘要不一致",
        ));
    }

    let comparison = need_object(g(receipt, "comparison"), "receipt.comparison")?;
    let comp_keys = ["counterpart", "agreement", "first_divergence"];
    need_keys(comparison, "receipt.comparison", &comp_keys)?;
    no_extra_keys(comparison, "receipt.comparison", &comp_keys)?;
    let counterpart = need_object(
        g(comparison, "counterpart"),
        "receipt.comparison.counterpart",
    )?;
    let cp_keys = ["side", "receipt_digest", "status"];
    need_keys(counterpart, "receipt.comparison.counterpart", &cp_keys)?;
    no_extra_keys(counterpart, "receipt.comparison.counterpart", &cp_keys)?;
    need_enum(
        g(counterpart, "side"),
        "receipt.comparison.counterpart.side",
        &SIDES,
    )?;
    need_sha(
        g(counterpart, "receipt_digest"),
        "receipt.comparison.counterpart.receipt_digest",
    )?;
    need_enum(
        g(counterpart, "status"),
        "receipt.comparison.counterpart.status",
        &STATUSES,
    )?;
    let agreement = need_enum(
        g(comparison, "agreement"),
        "receipt.comparison.agreement",
        &AGREEMENTS,
    )?;
    let first_div = g(comparison, "first_divergence");
    if agreement == "same" {
        if !py_eq(
            g(counterpart, "receipt_digest"),
            g(receipt, "receipt_digest"),
        ) {
            return Err(breach(
                "receipt.comparison.agreement=same 要求两侧 receipt_digest 相等",
            ));
        }
        if !first_div.is_null() {
            return Err(breach(
                "receipt.comparison.agreement=same 要求 first_divergence=null",
            ));
        }
    } else if agreement == "different" {
        if first_div.is_null() {
            return Err(breach(
                "receipt.comparison.agreement=different 必须给出 first_divergence",
            ));
        }
    } else if !first_div.is_null() {
        return Err(breach(
            "receipt.comparison.agreement=not_compared 时 first_divergence 必须为 null",
        ));
    }
    if !first_div.is_null() {
        let divergence = need_object(first_div, "receipt.comparison.first_divergence")?;
        let div_keys = ["kind", "sequence", "left_value", "right_value"];
        need_keys(divergence, "receipt.comparison.first_divergence", &div_keys)?;
        no_extra_keys(
            divergence,
            "receipt.comparison.first_divergence",
            &[
                "kind",
                "sequence",
                "left_value",
                "right_value",
                "path",
                "entry_id",
                "field",
                "byte_offset",
            ],
        )?;
        need_enum(
            g(divergence, "kind"),
            "receipt.comparison.first_divergence.kind",
            &DIVERGENCE_KINDS,
        )?;
        need_int(
            g(divergence, "sequence"),
            "receipt.comparison.first_divergence.sequence",
            0,
        )?;
    }

    let exit_code = need_int(exit_val, "receipt.exit_code", 0)?;
    let exit_num = exit_code.to_i64().unwrap_or(-1);
    if !(0..=3).contains(&exit_num) {
        return Err(breach(format!(
            "receipt.exit_code 只允许 0/1/2/3（实际 {}）",
            exit_val.py_repr()
        )));
    }
    Ok(())
}

// ----------------------------------------------------------- receipt-verify
fn need_divergence(value: &JsonValue, where_: &str) -> Result<(), OrganError> {
    let divergence = need_object(value, where_)?;
    let keys = ["kind", "sequence", "left_value", "right_value"];
    need_keys(divergence, where_, &keys)?;
    no_extra_keys(
        divergence,
        where_,
        &[
            "kind",
            "sequence",
            "left_value",
            "right_value",
            "path",
            "entry_id",
            "field",
            "byte_offset",
        ],
    )?;
    need_enum(
        g(divergence, "kind"),
        &format!("{}.kind", where_),
        &DIVERGENCE_KINDS,
    )?;
    need_int(
        g(divergence, "sequence"),
        &format!("{}.sequence", where_),
        0,
    )?;
    for label in ["left_value", "right_value"] {
        let item = g(divergence, label);
        let ok = item.is_null()
            || matches!(
                item,
                JsonValue::Str(_) | JsonValue::Int(_) | JsonValue::BigInt(_) | JsonValue::Bool(_)
            );
        if !ok {
            return Err(breach(format!(
                "{}.{} 只允许字符串/整数/布尔/null",
                where_, label
            )));
        }
    }
    for (label, maximum) in [
        ("path", 1024usize),
        ("entry_id", 2048usize),
        ("field", 512usize),
    ] {
        if divergence.contains_key(label) {
            need_str(
                g(divergence, label),
                &format!("{}.{}", where_, label),
                1,
                maximum,
            )?;
        }
    }
    if divergence.contains_key("byte_offset") {
        need_int(
            g(divergence, "byte_offset"),
            &format!("{}.byte_offset", where_),
            0,
        )?;
    }
    Ok(())
}

pub fn validate_verify(verify: &JsonValue) -> Result<(), OrganError> {
    need_keys(verify, "verify", &VERIFY_REQUIRED)?;
    no_extra_keys(verify, "verify", &VERIFY_REQUIRED)?;
    need_const(
        g(verify, "schema"),
        "verify.schema",
        &JsonValue::str(VERIFY_SCHEMA),
    )?;
    need_delivery_id(g(verify, "delivery_id"), "verify.delivery_id")?;

    let verifier = need_object(g(verify, "verifier"), "verify.verifier")?;
    let verifier_keys = ["party_id", "tool"];
    need_keys(verifier, "verify.verifier", &verifier_keys)?;
    no_extra_keys(verifier, "verify.verifier", &verifier_keys)?;
    need_str(g(verifier, "party_id"), "verify.verifier.party_id", 1, 80)?;
    need_str(g(verifier, "tool"), "verify.verifier.tool", 1, 80)?;

    let artifact = need_object(g(verify, "artifact"), "verify.artifact")?;
    let art_keys = ["filename", "format", "size_bytes", "sha256"];
    need_keys(artifact, "verify.artifact", &art_keys)?;
    no_extra_keys(artifact, "verify.artifact", &art_keys)?;
    let filename = need_str(g(artifact, "filename"), "verify.artifact.filename", 1, 255)?;
    if !file_name_ok(filename) {
        return Err(breach(
            "verify.artifact.filename 不得含路径分隔符或盘符冒号",
        ));
    }
    need_enum(g(artifact, "format"), "verify.artifact.format", &FORMATS)?;
    need_int(g(artifact, "size_bytes"), "verify.artifact.size_bytes", 1)?;
    need_sha(g(artifact, "sha256"), "verify.artifact.sha256")?;

    let profile_ref = need_object(g(verify, "profile_ref"), "verify.profile_ref")?;
    let ref_keys = ["delivery_id", "sha256"];
    need_keys(profile_ref, "verify.profile_ref", &ref_keys)?;
    no_extra_keys(profile_ref, "verify.profile_ref", &ref_keys)?;
    need_delivery_id(
        g(profile_ref, "delivery_id"),
        "verify.profile_ref.delivery_id",
    )?;
    need_sha(g(profile_ref, "sha256"), "verify.profile_ref.sha256")?;
    if !py_eq(g(profile_ref, "delivery_id"), g(verify, "delivery_id")) {
        return Err(breach(
            "verify.profile_ref.delivery_id 必须等于 verify.delivery_id",
        ));
    }

    let receipt_ref = need_object(g(verify, "receipt_ref"), "verify.receipt_ref")?;
    let rr_keys = [
        "delivery_id",
        "sha256",
        "status",
        "receipt_digest",
        "artifact_sha256",
        "manifest_sha256",
    ];
    need_keys(receipt_ref, "verify.receipt_ref", &rr_keys)?;
    no_extra_keys(receipt_ref, "verify.receipt_ref", &rr_keys)?;
    need_delivery_id(
        g(receipt_ref, "delivery_id"),
        "verify.receipt_ref.delivery_id",
    )?;
    if !py_eq(g(receipt_ref, "delivery_id"), g(verify, "delivery_id")) {
        return Err(breach(
            "verify.receipt_ref.delivery_id 必须等于 verify.delivery_id",
        ));
    }
    need_enum(
        g(receipt_ref, "status"),
        "verify.receipt_ref.status",
        &STATUSES,
    )?;
    for key in [
        "sha256",
        "receipt_digest",
        "artifact_sha256",
        "manifest_sha256",
    ] {
        need_sha(g(receipt_ref, key), &format!("verify.receipt_ref.{}", key))?;
    }

    let reread = need_object(g(verify, "reread"), "verify.reread")?;
    let reread_keys = [
        "artifact_sha256_before",
        "artifact_sha256_after",
        "artifact_unchanged",
        "entries_total",
        "entries_read",
        "claimed_manifest_sha256",
        "recomputed_manifest_sha256",
        "manifest_match",
    ];
    need_keys(reread, "verify.reread", &reread_keys)?;
    no_extra_keys(reread, "verify.reread", &reread_keys)?;
    for key in ["artifact_sha256_before", "artifact_sha256_after"] {
        need_sha(g(reread, key), &format!("verify.reread.{}", key))?;
    }
    need_const(
        g(reread, "artifact_unchanged"),
        "verify.reread.artifact_unchanged",
        &JsonValue::Bool(true),
    )?;
    let total = need_int(g(reread, "entries_total"), "verify.reread.entries_total", 0)?;
    let read = need_int(g(reread, "entries_read"), "verify.reread.entries_read", 0)?;
    if read.cmp_val(&total) == Ordering::Greater {
        return Err(breach(format!(
            "verify.reread.entries_read 不得大于 entries_total（{} > {}）",
            read.to_py_string(),
            total.to_py_string()
        )));
    }
    for key in ["claimed_manifest_sha256", "recomputed_manifest_sha256"] {
        need_sha(g(reread, key), &format!("verify.reread.{}", key))?;
    }
    let manifest_match = match g(reread, "manifest_match").as_bool() {
        Some(b) => b,
        None => return Err(breach("verify.reread.manifest_match 必须是布尔")),
    };
    if manifest_match
        != py_eq(
            g(reread, "claimed_manifest_sha256"),
            g(reread, "recomputed_manifest_sha256"),
        )
    {
        return Err(breach(
            "verify.reread.manifest_match 必须等于两份 manifest 摘要是否相等",
        ));
    }
    if !py_eq(
        g(reread, "artifact_sha256_before"),
        g(reread, "artifact_sha256_after"),
    ) {
        return Err(breach(
            "verify.reread 读取前后工件 sha256 必须相等（只读门）",
        ));
    }
    if !py_eq(g(reread, "artifact_sha256_before"), g(artifact, "sha256")) {
        return Err(breach(
            "verify.reread 的工件 sha256 必须等于 verify.artifact.sha256",
        ));
    }

    let recompute = need_object(g(verify, "recompute"), "verify.recompute")?;
    let recompute_keys = [
        "performed",
        "trusted_receipt_numbers",
        "trusted_receipt_results",
        "source",
        "status",
        "coverage_summary",
        "finding_counts",
        "first_divergence",
    ];
    need_keys(recompute, "verify.recompute", &recompute_keys)?;
    no_extra_keys(recompute, "verify.recompute", &recompute_keys)?;
    need_const(
        g(recompute, "performed"),
        "verify.recompute.performed",
        &JsonValue::Bool(true),
    )?;
    need_const(
        g(recompute, "trusted_receipt_numbers"),
        "verify.recompute.trusted_receipt_numbers",
        &JsonValue::Bool(false),
    )?;
    need_const(
        g(recompute, "trusted_receipt_results"),
        "verify.recompute.trusted_receipt_results",
        &JsonValue::Bool(false),
    )?;
    need_const(
        g(recompute, "source"),
        "verify.recompute.source",
        &JsonValue::str(RECOMPUTE_SOURCE),
    )?;
    let recompute_status = need_enum(g(recompute, "status"), "verify.recompute.status", &STATUSES)?;

    let summary = need_object(
        g(recompute, "coverage_summary"),
        "verify.recompute.coverage_summary",
    )?;
    let summary_keys = [
        "required_entry_total",
        "required_entry_checked",
        "required_auditor_total",
        "required_auditor_checked",
        "status",
    ];
    need_keys(summary, "verify.recompute.coverage_summary", &summary_keys)?;
    no_extra_keys(summary, "verify.recompute.coverage_summary", &summary_keys)?;
    let mut values: Vec<IntVal> = Vec::new();
    for key in &summary_keys[..4] {
        values.push(need_int(
            g(summary, key),
            &format!("verify.recompute.coverage_summary.{}", key),
            0,
        )?);
    }
    let summary_status = need_enum(
        g(summary, "status"),
        "verify.recompute.coverage_summary.status",
        &MANIFEST_STATUSES,
    )?;
    if values[1].cmp_val(&values[0]) == Ordering::Greater {
        return Err(breach(
            "verify.recompute.coverage_summary.required_entry_checked 不得大于总数",
        ));
    }
    if values[3].cmp_val(&values[2]) == Ordering::Greater {
        return Err(breach(
            "verify.recompute.coverage_summary.required_auditor_checked 不得大于总数",
        ));
    }
    if summary_status == "complete"
        && (values[1].cmp_val(&values[0]) != Ordering::Equal
            || values[3].cmp_val(&values[2]) != Ordering::Equal)
    {
        return Err(breach(
            "verify.recompute.coverage_summary.status=complete 要求必需项全部 checked",
        ));
    }

    let counts = need_object(
        g(recompute, "finding_counts"),
        "verify.recompute.finding_counts",
    )?;
    let counts_keys = ["error", "warn", "info", "blocking"];
    need_keys(counts, "verify.recompute.finding_counts", &counts_keys)?;
    no_extra_keys(counts, "verify.recompute.finding_counts", &counts_keys)?;
    let mut count_values: Vec<IntVal> = Vec::new();
    for key in counts_keys {
        count_values.push(need_int(
            g(counts, key),
            &format!("verify.recompute.finding_counts.{}", key),
            0,
        )?);
    }
    if count_values[3].cmp_val(&count_values[0]) == Ordering::Greater {
        return Err(breach(
            "verify.recompute.finding_counts.blocking 不得大于 error（只有 error 可阻断）",
        ));
    }
    if recompute_status == "accepted" && (nonzero(&count_values[0]) || nonzero(&count_values[3])) {
        return Err(breach(
            "verify.recompute.status=accepted 不得带 error/blocking 缺陷",
        ));
    }
    if recompute_status == "accepted" && summary_status != "complete" {
        return Err(breach(
            "verify.recompute.status=accepted 要求重算覆盖 complete",
        ));
    }

    let recompute_first = g(recompute, "first_divergence");
    if !recompute_first.is_null() {
        need_divergence(recompute_first, "verify.recompute.first_divergence")?;
    }

    let integrity = need_object(g(verify, "integrity"), "verify.integrity")?;
    let integrity_keys = [
        "scope",
        "artifact_sha256_recheck",
        "profile_sha256_recheck",
        "manifest_sha256_recheck",
    ];
    need_keys(integrity, "verify.integrity", &integrity_keys)?;
    no_extra_keys(integrity, "verify.integrity", &integrity_keys)?;
    need_const(
        g(integrity, "scope"),
        "verify.integrity.scope",
        &JsonValue::str(INTEGRITY_SCOPE),
    )?;
    let mut recheck_flags: Vec<bool> = Vec::new();
    for key in &integrity_keys[1..] {
        match g(integrity, key).as_bool() {
            Some(b) => recheck_flags.push(b),
            None => return Err(breach(format!("verify.integrity.{} 必须是布尔", key))),
        }
    }
    if recheck_flags[0] != py_eq(g(artifact, "sha256"), g(receipt_ref, "artifact_sha256")) {
        return Err(breach(
            "verify.integrity.artifact_sha256_recheck 必须等于重读 sha256 与回执声明是否相等",
        ));
    }
    if recheck_flags[2]
        != py_eq(
            g(reread, "claimed_manifest_sha256"),
            g(receipt_ref, "manifest_sha256"),
        )
    {
        return Err(breach(
            "verify.integrity.manifest_sha256_recheck 必须等于 manifest 文件摘要与回执声明是否相等",
        ));
    }

    let comparison = need_object(g(verify, "comparison"), "verify.comparison")?;
    let comparison_keys = ["status", "first_divergence", "mismatch_count"];
    need_keys(comparison, "verify.comparison", &comparison_keys)?;
    no_extra_keys(comparison, "verify.comparison", &comparison_keys)?;
    let state = need_enum(
        g(comparison, "status"),
        "verify.comparison.status",
        &COMPARISONS,
    )?;
    let mismatches = need_int(
        g(comparison, "mismatch_count"),
        "verify.comparison.mismatch_count",
        0,
    )?;
    let comparison_first = g(comparison, "first_divergence");
    if !comparison_first.is_null() {
        need_divergence(comparison_first, "verify.comparison.first_divergence")?;
    }
    if !py_eq(comparison_first, recompute_first) {
        return Err(breach(
            "verify.comparison.first_divergence 必须与 recompute.first_divergence 一致",
        ));
    }
    if nonzero(&mismatches) && comparison_first.is_null() {
        return Err(breach(
            "verify.comparison.mismatch_count > 0 时必须给出 first_divergence",
        ));
    }
    if state == "match" {
        if !comparison_first.is_null() || nonzero(&mismatches) {
            return Err(breach(
                "verify.comparison.status=match 要求 first_divergence=null 且 mismatch_count=0",
            ));
        }
        if recompute_status != g(receipt_ref, "status").as_str().unwrap_or("") {
            return Err(breach(
                "verify.comparison.status=match 要求重算状态与被核回执一致",
            ));
        }
        if !recheck_flags.iter().all(|b| *b) {
            return Err(breach(
                "verify.comparison.status=match 要求三项输入摘要重核全部为真",
            ));
        }
    } else if state == "mismatch" {
        if comparison_first.is_null() || !nonzero(&mismatches) {
            return Err(breach(
                "verify.comparison.status=mismatch 必须给出 first_divergence 且 mismatch_count≥1",
            ));
        }
    } else if state == "incomplete" && recompute_status != "incomplete" {
        return Err(breach(
            "verify.comparison.status=incomplete 要求重算也是 incomplete",
        ));
    }

    let exit_code = need_int(g(verify, "exit_code"), "verify.exit_code", 0)?;
    let expected = comparison_exit(&state).unwrap_or(-1);
    if exit_code.to_i64() != Some(expected as i64) {
        return Err(breach(format!(
            "verify.exit_code 必须与 comparison.status 对应：{} -> {}（实际 {}）",
            state,
            expected,
            g(verify, "exit_code").py_repr()
        )));
    }
    Ok(())
}
