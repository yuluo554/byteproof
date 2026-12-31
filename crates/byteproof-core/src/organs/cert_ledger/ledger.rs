//! 台账（inventory）：把已解码的条目事实归并成去重、配对、排序后的台账。
//! 1:1 port of `cert_ledger/ledger.py`。

use super::spec::{LEDGER_KIND, SOURCE_KINDS};
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use std::collections::BTreeMap;

fn get_or(entry: &JsonValue, key: &str, default: JsonValue) -> JsonValue {
    entry.get(key).cloned().unwrap_or(default)
}

/// `_text(value)`: `"" if value is None else str(value)`.
fn text_of(value: Option<&JsonValue>) -> String {
    match value {
        None | Some(JsonValue::Null) => String::new(),
        Some(v) => py_str(v),
    }
}

fn str_tuple(value: Option<&JsonValue>) -> Result<Vec<JsonValue>, OrganError> {
    match value {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(items)) => Ok(items
            .iter()
            .map(|item| JsonValue::str(py_str(item)))
            .collect()),
        _ => Err(OrganError::value_error("证书字段必须是字符串数组")),
    }
}

fn source_sort_key(source: &JsonValue) -> (i64, String, String) {
    let kind = source
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("file");
    let order = match kind {
        "file" => 0,
        "container" => 1,
        "store" => 2,
        _ => 99,
    };
    let path = source
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let alias = match source.get("alias") {
        Some(v) if v.truthy() => py_str(v),
        _ => String::new(),
    };
    (order, path, alias)
}

fn merge_sources(existing: Option<&JsonValue>, source: &JsonValue) -> JsonValue {
    let mut all: Vec<JsonValue> = match existing {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    all.push(source.clone());
    all.sort_by_key(source_sort_key);
    JsonValue::Array(all)
}

fn source_record(raw: Option<&JsonValue>, index: usize) -> Result<JsonValue, OrganError> {
    let raw = match raw {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(OrganError::value_error(format!(
                "entries[{}].source 必须是对象",
                index
            )))
        }
    };
    let kind_val = get_or(raw, "kind", JsonValue::str("file"));
    let kind_ok = kind_val
        .as_str()
        .map(|s| SOURCE_KINDS.contains(&s))
        .unwrap_or(false);
    if !kind_ok {
        return Err(OrganError::value_error(format!(
            "entries[{}].source.kind 非法：{}",
            index,
            kind_val.py_repr()
        )));
    }
    let path_val = get_or(raw, "path", JsonValue::str(""));
    let path_ok = path_val.as_str().map(|s| !s.is_empty()).unwrap_or(false);
    if !path_ok {
        return Err(OrganError::value_error(format!(
            "entries[{}].source.path 必须是非空字符串",
            index
        )));
    }
    Ok(JsonValue::obj(vec![
        ("kind", kind_val),
        ("path", path_val),
        (
            "container_format",
            get_or(raw, "container_format", JsonValue::Null),
        ),
        ("alias", get_or(raw, "alias", JsonValue::Null)),
        ("entry_type", get_or(raw, "entry_type", JsonValue::Null)),
        ("store_name", get_or(raw, "store_name", JsonValue::Null)),
        ("posix_mode", get_or(raw, "posix_mode", JsonValue::Null)),
    ]))
}

fn cert_record(entry: &JsonValue, source: JsonValue) -> Result<JsonValue, OrganError> {
    let fingerprint = match entry.get("fingerprint_sha256") {
        Some(JsonValue::Str(s)) if !s.is_empty() => s.clone(),
        _ => {
            return Err(OrganError::value_error(
                "kind=cert 的条目必须有 fingerprint_sha256",
            ))
        }
    };
    let (display, der) = match entry.get("subject") {
        Some(JsonValue::Object(pairs)) => (
            text_of(pairs.iter().find(|(k, _)| k == "display").map(|(_, v)| v)),
            text_of(
                pairs
                    .iter()
                    .find(|(k, _)| k == "der_sha256")
                    .map(|(_, v)| v),
            ),
        ),
        other => (text_of(other), text_of(entry.get("subject_der_sha256"))),
    };
    let (issuer_display, issuer_der) = match entry.get("issuer") {
        Some(JsonValue::Object(pairs)) => (
            text_of(pairs.iter().find(|(k, _)| k == "display").map(|(_, v)| v)),
            text_of(
                pairs
                    .iter()
                    .find(|(k, _)| k == "der_sha256")
                    .map(|(_, v)| v),
            ),
        ),
        other => (text_of(other), text_of(entry.get("issuer_der_sha256"))),
    };
    let empty_san = JsonValue::Object(Vec::new());
    let san: &JsonValue = match entry.get("san") {
        Some(v) if v.as_object().is_some() => v,
        _ => &empty_san,
    };
    let bits = entry.get("key_bits").cloned().unwrap_or(JsonValue::Null);
    match &bits {
        JsonValue::Null | JsonValue::Int(_) | JsonValue::BigInt(_) => {}
        _ => return Err(OrganError::value_error("key_bits 必须是整数或 null")),
    }
    let is_ca = entry.get("is_ca").map(|v| v.truthy()).unwrap_or(false);
    Ok(JsonValue::obj(vec![
        ("fingerprint_sha256", JsonValue::str(fingerprint)),
        (
            "spki_sha256",
            JsonValue::str(text_of(entry.get("spki_sha256"))),
        ),
        (
            "subject",
            JsonValue::obj(vec![
                ("display", JsonValue::str(display)),
                ("der_sha256", JsonValue::str(der)),
            ]),
        ),
        (
            "issuer",
            JsonValue::obj(vec![
                ("display", JsonValue::str(issuer_display)),
                ("der_sha256", JsonValue::str(issuer_der)),
            ]),
        ),
        (
            "san",
            JsonValue::obj(vec![
                ("dns", JsonValue::Array(str_tuple(san.get("dns"))?)),
                ("ip", JsonValue::Array(str_tuple(san.get("ip"))?)),
                ("email", JsonValue::Array(str_tuple(san.get("email"))?)),
                ("uri", JsonValue::Array(str_tuple(san.get("uri"))?)),
            ]),
        ),
        (
            "not_before",
            JsonValue::str(text_of(entry.get("not_before"))),
        ),
        ("not_after", JsonValue::str(text_of(entry.get("not_after")))),
        ("key_algo", JsonValue::str(text_of(entry.get("key_algo")))),
        ("key_bits", bits),
        ("curve", get_or(entry, "curve", JsonValue::Null)),
        ("sig_algo", JsonValue::str(text_of(entry.get("sig_algo")))),
        (
            "key_usage",
            JsonValue::Array(str_tuple(entry.get("key_usage"))?),
        ),
        (
            "extended_key_usage",
            JsonValue::Array(str_tuple(entry.get("extended_key_usage"))?),
        ),
        ("is_ca", JsonValue::Bool(is_ca)),
        (
            "subject_key_id",
            get_or(entry, "subject_key_id", JsonValue::Null),
        ),
        ("sources", JsonValue::Array(vec![source])),
    ]))
}

fn key_record(entry: &JsonValue, source: JsonValue, encrypted: bool, spki: JsonValue) -> JsonValue {
    JsonValue::obj(vec![
        ("spki_sha256", spki),
        ("key_algo", JsonValue::str(text_of(entry.get("key_algo")))),
        ("key_bits", get_or(entry, "key_bits", JsonValue::Null)),
        ("curve", get_or(entry, "curve", JsonValue::Null)),
        ("encrypted", JsonValue::Bool(encrypted)),
        ("paired_cert_fingerprint", JsonValue::Null),
        ("sources", JsonValue::Array(vec![source])),
    ])
}

fn container_record(entry: &JsonValue, index: usize) -> Result<JsonValue, OrganError> {
    let path_val = entry.get("path").cloned().unwrap_or(JsonValue::Null);
    let path_ok = path_val.as_str().map(|s| !s.is_empty()).unwrap_or(false);
    if !path_ok {
        return Err(OrganError::value_error(format!(
            "entries[{}] 容器条目必须有 path",
            index
        )));
    }
    let raw_entries = get_or(entry, "entries", JsonValue::Array(Vec::new()));
    let items_in = match &raw_entries {
        JsonValue::Array(items) => items.clone(),
        _ => {
            return Err(OrganError::value_error(format!(
                "entries[{}].entries 必须是数组",
                index
            )))
        }
    };
    let mut items: Vec<JsonValue> = Vec::new();
    for item in &items_in {
        if item.as_object().is_none() {
            return Err(OrganError::value_error(format!(
                "entries[{}].entries 的每一项必须是对象",
                index
            )));
        }
        items.push(JsonValue::obj(vec![
            ("alias", get_or(item, "alias", JsonValue::Null)),
            (
                "entry_type",
                JsonValue::str(text_of(item.get("entry_type"))),
            ),
            (
                "fingerprint_sha256",
                get_or(item, "fingerprint_sha256", JsonValue::Null),
            ),
            ("spki_sha256", get_or(item, "spki_sha256", JsonValue::Null)),
        ]));
    }
    let has_private_key = entry
        .get("has_private_key")
        .map(|v| v.truthy())
        .unwrap_or(false);
    Ok(JsonValue::obj(vec![
        ("path", path_val),
        ("format", JsonValue::str(text_of(entry.get("format")))),
        ("has_private_key", JsonValue::Bool(has_private_key)),
        ("password", get_or(entry, "password", JsonValue::Null)),
        ("unreadable", get_or(entry, "unreadable", JsonValue::Null)),
        ("entries", JsonValue::Array(items)),
    ]))
}

fn pair_certs(
    keys: &BTreeMap<String, JsonValue>,
    certs: &BTreeMap<String, JsonValue>,
) -> BTreeMap<String, String> {
    let mut by_spki: BTreeMap<String, String> = BTreeMap::new();
    for record in certs.values() {
        let spki = match record.get("spki_sha256") {
            Some(v) if v.truthy() => py_str(v),
            _ => continue,
        };
        let fp = record
            .get("fingerprint_sha256")
            .map(py_str)
            .unwrap_or_default();
        let replace = match by_spki.get(&spki) {
            None => true,
            Some(current) => fp < *current,
        };
        if replace {
            by_spki.insert(spki, fp);
        }
    }
    by_spki
        .into_iter()
        .filter(|(spki, _)| keys.contains_key(spki))
        .collect()
}

/// 归并条目事实，返回台账形状 `{certs, keys, containers, diagnostics, summary}`。
pub fn build_ledger(entries: &JsonValue) -> Result<JsonValue, OrganError> {
    let entries_arr = match entries {
        JsonValue::Array(items) => items.clone(),
        _ => return Err(OrganError::value_error("subject.entries 必须是数组")),
    };

    let mut certs: BTreeMap<String, JsonValue> = BTreeMap::new();
    let mut keys: BTreeMap<String, JsonValue> = BTreeMap::new();
    let mut locked: Vec<(String, JsonValue)> = Vec::new();
    let mut containers: Vec<JsonValue> = Vec::new();
    let mut diagnostics: Vec<JsonValue> = Vec::new();

    for (index, entry) in entries_arr.iter().enumerate() {
        if entry.as_object().is_none() {
            return Err(OrganError::value_error(format!(
                "entries[{}] 必须是对象",
                index
            )));
        }
        let kind = entry.get("kind").cloned().unwrap_or(JsonValue::Null);
        match &kind {
            JsonValue::Str(s) if s == "cert" => {
                let source = source_record(entry.get("source"), index)?;
                let record = cert_record(entry, source.clone())?;
                let fingerprint = record
                    .get("fingerprint_sha256")
                    .map(py_str)
                    .unwrap_or_default();
                if let Some(existing) = certs.get_mut(&fingerprint) {
                    let merged = merge_sources(existing.get("sources"), &source);
                    existing.set("sources", merged);
                } else {
                    certs.insert(fingerprint, record);
                }
            }
            JsonValue::Str(s) if s == "key" => {
                let source = source_record(entry.get("source"), index)?;
                let spki = match entry.get("spki_sha256") {
                    Some(JsonValue::Str(s)) if !s.is_empty() => s.clone(),
                    _ => return Err(OrganError::value_error("kind=key 的条目必须有 spki_sha256")),
                };
                if let Some(existing) = keys.get_mut(&spki) {
                    let merged = merge_sources(existing.get("sources"), &source);
                    existing.set("sources", merged);
                } else {
                    let encrypted = entry.get("encrypted").map(|v| v.truthy()).unwrap_or(false);
                    let record = key_record(entry, source, encrypted, JsonValue::str(spki.clone()));
                    keys.insert(spki, record);
                }
            }
            JsonValue::Str(s) if s == "locked_key" => {
                let source = source_record(entry.get("source"), index)?;
                let identity = format!(
                    "\u{0}locked:{}:{}",
                    text_of(source.get("kind")),
                    text_of(source.get("path"))
                );
                if let Some((_, existing)) = locked.iter_mut().find(|(key, _)| *key == identity) {
                    let merged = merge_sources(existing.get("sources"), &source);
                    existing.set("sources", merged);
                } else {
                    let record = key_record(entry, source, true, JsonValue::Null);
                    locked.push((identity, record));
                }
            }
            JsonValue::Str(s) if s == "container" => {
                let record = container_record(entry, index)?;
                containers.push(record.clone());
                let raw_items: Vec<JsonValue> = match entry.get("entries") {
                    Some(JsonValue::Array(items)) => items.clone(),
                    _ => Vec::new(),
                };
                for item in &raw_items {
                    let alias = get_or(item, "alias", JsonValue::Null);
                    let is_private = item
                        .get("entry_type")
                        .and_then(|v| v.as_str())
                        .map(|s| s == "privateKey")
                        .unwrap_or(false);
                    let spki_val = item.get("spki_sha256").cloned().unwrap_or(JsonValue::Null);
                    if is_private && spki_val.truthy() {
                        let spki = py_str(&spki_val);
                        let source = JsonValue::obj(vec![
                            ("kind", JsonValue::str("container")),
                            ("path", get_or(&record, "path", JsonValue::str(""))),
                            (
                                "container_format",
                                get_or(&record, "format", JsonValue::str("")),
                            ),
                            ("alias", alias),
                            ("entry_type", JsonValue::str("privateKey")),
                            ("store_name", JsonValue::Null),
                            ("posix_mode", JsonValue::Null),
                        ]);
                        if let Some(existing) = keys.get_mut(&spki) {
                            let merged = merge_sources(existing.get("sources"), &source);
                            existing.set("sources", merged);
                        } else {
                            keys.insert(
                                spki.clone(),
                                JsonValue::obj(vec![
                                    ("spki_sha256", JsonValue::str(spki)),
                                    ("key_algo", JsonValue::str("")),
                                    ("key_bits", JsonValue::Null),
                                    ("curve", JsonValue::Null),
                                    ("encrypted", JsonValue::Bool(true)),
                                    ("paired_cert_fingerprint", JsonValue::Null),
                                    ("sources", JsonValue::Array(vec![source])),
                                ]),
                            );
                        }
                    }
                }
            }
            JsonValue::Str(s) if s == "diagnostic" => {
                diagnostics.push(JsonValue::obj(vec![
                    ("code", JsonValue::str(text_of(entry.get("code")))),
                    ("path", JsonValue::str(text_of(entry.get("path")))),
                    ("stage", JsonValue::str(text_of(entry.get("stage")))),
                    ("detail", JsonValue::str(text_of(entry.get("detail")))),
                ]));
            }
            JsonValue::Null => {
                return Err(OrganError::value_error(format!(
                    "entries[{}] 缺少 kind",
                    index
                )))
            }
            other => {
                diagnostics.push(JsonValue::obj(vec![
                    ("code", JsonValue::str("PARSE_UNSUPPORTED")),
                    ("path", JsonValue::str(text_of(entry.get("path")))),
                    ("stage", JsonValue::str("container")),
                    (
                        "detail",
                        JsonValue::str(format!("{} 未展开（当前版本不读该容器）", py_str(other))),
                    ),
                ]));
            }
        }
    }

    let paired = pair_certs(&keys, &certs);
    for (spki, record) in keys.iter_mut() {
        if let Some(fp) = paired.get(spki) {
            record.set("paired_cert_fingerprint", JsonValue::str(fp.clone()));
        }
    }
    for (_, record) in locked.iter_mut() {
        record.set("paired_cert_fingerprint", JsonValue::Null);
    }

    let ordered_certs: Vec<JsonValue> = certs.values().cloned().collect();
    let mut ordered_keys: Vec<JsonValue> = keys
        .values()
        .cloned()
        .chain(locked.iter().map(|(_, r)| r.clone()))
        .collect();
    ordered_keys.sort_by(|a, b| {
        let ka = a.get("spki_sha256");
        let kb = b.get("spki_sha256");
        let na = matches!(ka, None | Some(JsonValue::Null));
        let nb = matches!(kb, None | Some(JsonValue::Null));
        let sa = if na { String::new() } else { text_of(ka) };
        let sb = if nb { String::new() } else { text_of(kb) };
        na.cmp(&nb).then_with(|| sa.cmp(&sb))
    });
    let mut ordered_diagnostics = diagnostics.clone();
    ordered_diagnostics.sort_by(|a, b| {
        let key = |v: &JsonValue| -> (String, String, String, String) {
            (
                text_of(v.get("code")),
                text_of(v.get("path")),
                text_of(v.get("stage")),
                text_of(v.get("detail")),
            )
        };
        key(a).cmp(&key(b))
    });
    let mut ordered_containers = containers.clone();
    ordered_containers.sort_by_key(|a| text_of(a.get("path")));

    Ok(JsonValue::obj(vec![
        ("schema_version", JsonValue::Int(1)),
        ("kind", JsonValue::str(LEDGER_KIND)),
        ("certs", JsonValue::Array(ordered_certs.clone())),
        ("keys", JsonValue::Array(ordered_keys.clone())),
        ("containers", JsonValue::Array(ordered_containers.clone())),
        ("diagnostics", JsonValue::Array(ordered_diagnostics.clone())),
        (
            "summary",
            JsonValue::obj(vec![
                ("certs", JsonValue::Int(ordered_certs.len() as i64)),
                ("keys", JsonValue::Int(ordered_keys.len() as i64)),
                (
                    "containers",
                    JsonValue::Int(ordered_containers.len() as i64),
                ),
                (
                    "diagnostics",
                    JsonValue::Int(ordered_diagnostics.len() as i64),
                ),
                ("paired", JsonValue::Int(paired.len() as i64)),
            ]),
        ),
    ]))
}

/// 校验已给出的台账（缺字段 -> 退出码 2）；只做形状检查，不重算事实。
pub fn validate_ledger(ledger: &JsonValue) -> Result<JsonValue, OrganError> {
    if ledger.as_object().is_none() {
        return Err(OrganError::value_error("subject.ledger 必须是对象"));
    }
    for field in ["certs", "keys", "containers", "diagnostics"] {
        let value = ledger
            .get(field)
            .cloned()
            .unwrap_or(JsonValue::Array(Vec::new()));
        let ok = match &value {
            JsonValue::Array(items) => items.iter().all(|item| item.as_object().is_some()),
            _ => false,
        };
        if !ok {
            return Err(OrganError::value_error(format!(
                "ledger.{} 必须是对象数组",
                field
            )));
        }
    }
    Ok(ledger.clone())
}
