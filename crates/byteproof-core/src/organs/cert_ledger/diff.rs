//! 基线差异：added / removed / rotated。
//! 1:1 port of `cert_ledger/diff.py`.

use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use std::collections::BTreeMap;

fn row_obj(fp: JsonValue, spki: JsonValue, subject: JsonValue, der: JsonValue) -> JsonValue {
    JsonValue::obj(vec![
        ("fingerprint_sha256", fp),
        ("spki_sha256", spki),
        ("subject", subject),
        ("subject_der_sha256", der),
    ])
}

pub fn certificate_rows(ledger: &JsonValue) -> Vec<JsonValue> {
    let mut rows: Vec<JsonValue> = Vec::new();
    if let Some(JsonValue::Array(certs)) = ledger.get("certs") {
        for record in certs {
            if record.as_object().is_none() {
                continue;
            }
            let subject = record.get("subject");
            let (display, der) = match subject {
                Some(JsonValue::Object(pairs)) => (
                    pairs
                        .iter()
                        .find(|(k, _)| k == "display")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| JsonValue::str("")),
                    pairs
                        .iter()
                        .find(|(k, _)| k == "der_sha256")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
                other => {
                    let text = match other {
                        Some(v) if v.truthy() => py_str(v),
                        _ => String::new(),
                    };
                    (JsonValue::str(text), JsonValue::str(""))
                }
            };
            rows.push(row_obj(
                JsonValue::str(text_of(record.get("fingerprint_sha256"))),
                JsonValue::str(text_of(record.get("spki_sha256"))),
                display,
                der,
            ));
        }
    }
    rows.sort_by_key(|a| text_of(a.get("fingerprint_sha256")));
    rows
}

fn text_of(value: Option<&JsonValue>) -> String {
    match value {
        None => py_str(&JsonValue::str("")),
        Some(v) => py_str(v),
    }
}

fn as_row(value: &JsonValue) -> JsonValue {
    if value.as_object().is_none() {
        return row_obj(
            JsonValue::str(""),
            JsonValue::str(""),
            JsonValue::str(""),
            JsonValue::str(""),
        );
    }
    row_obj(
        JsonValue::str(text_of(value.get("fingerprint_sha256"))),
        JsonValue::str(text_of(value.get("spki_sha256"))),
        JsonValue::str(text_of(value.get("subject"))),
        JsonValue::str(text_of(value.get("subject_der_sha256"))),
    )
}

fn row_key(row: &JsonValue, key: &str) -> String {
    row.get(key).map(py_str).unwrap_or_default()
}

/// 对一份旧报告做 added/removed/rotated；基线形状不对 -> `ValueError`（退出码 2）。
pub fn diff_against(
    baseline: &JsonValue,
    certificates: &[JsonValue],
) -> Result<JsonValue, OrganError> {
    if baseline.as_object().is_none() {
        return Err(OrganError::value_error(
            "subject.baseline 必须是对象（旧报告）",
        ));
    }
    let kind = baseline.get("kind").cloned().unwrap_or(JsonValue::Null);
    let kind_ok = match &kind {
        JsonValue::Null => true,
        JsonValue::Str(s) => s == "report",
        _ => false,
    };
    if !kind_ok {
        return Err(OrganError::value_error(format!(
            "subject.baseline.kind 必须是 report（收到 {}）",
            kind.py_repr()
        )));
    }
    let raw = match baseline.get("certificates") {
        None => Vec::new(),
        Some(JsonValue::Array(items)) => items.clone(),
        Some(_) => {
            return Err(OrganError::value_error(
                "subject.baseline.certificates 必须是数组",
            ))
        }
    };
    let before: Vec<JsonValue> = raw.iter().map(as_row).collect();
    let after: Vec<JsonValue> = certificates.to_vec();

    let mut before_by_fp: BTreeMap<String, JsonValue> = BTreeMap::new();
    for row in &before {
        before_by_fp.insert(row_key(row, "fingerprint_sha256"), row.clone());
    }
    let mut after_by_fp: BTreeMap<String, JsonValue> = BTreeMap::new();
    for row in &after {
        after_by_fp.insert(row_key(row, "fingerprint_sha256"), row.clone());
    }

    let added: Vec<JsonValue> = after_by_fp
        .iter()
        .filter(|(fp, _)| !before_by_fp.contains_key(*fp))
        .map(|(_, row)| row.clone())
        .collect();
    let removed: Vec<JsonValue> = before_by_fp
        .iter()
        .filter(|(fp, _)| !after_by_fp.contains_key(*fp))
        .map(|(_, row)| row.clone())
        .collect();

    let mut rotated: Vec<JsonValue> = Vec::new();
    let mut removed_left: Vec<JsonValue> = Vec::new();
    let mut added_used: Vec<String> = Vec::new();

    let mut removed_groups: BTreeMap<(String, String), Vec<JsonValue>> = BTreeMap::new();
    for row in &removed {
        removed_groups
            .entry((
                row_key(row, "subject_der_sha256"),
                row_key(row, "spki_sha256"),
            ))
            .or_default()
            .push(row.clone());
    }
    let mut added_groups: BTreeMap<(String, String), Vec<JsonValue>> = BTreeMap::new();
    for row in &added {
        added_groups
            .entry((
                row_key(row, "subject_der_sha256"),
                row_key(row, "spki_sha256"),
            ))
            .or_default()
            .push(row.clone());
    }

    for (group, gone) in &removed_groups {
        let fresh = match added_groups.get(group) {
            Some(rows) if !rows.is_empty() => rows.clone(),
            _ => {
                removed_left.extend(gone.iter().cloned());
                continue;
            }
        };
        for (old_row, new_row) in gone.iter().zip(fresh.iter()) {
            rotated.push(JsonValue::obj(vec![
                (
                    "subject",
                    new_row.get("subject").cloned().unwrap_or(JsonValue::Null),
                ),
                (
                    "subject_der_sha256",
                    new_row
                        .get("subject_der_sha256")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "spki_sha256",
                    new_row
                        .get("spki_sha256")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "from",
                    old_row
                        .get("fingerprint_sha256")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "to",
                    new_row
                        .get("fingerprint_sha256")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
            ]));
            added_used.push(row_key(new_row, "fingerprint_sha256"));
        }
        if gone.len() > fresh.len() {
            removed_left.extend(gone[fresh.len()..].iter().cloned());
        }
    }

    let added_left: Vec<JsonValue> = added
        .iter()
        .filter(|row| !added_used.contains(&row_key(row, "fingerprint_sha256")))
        .cloned()
        .collect();
    let mut removed_sorted = removed_left;
    removed_sorted.sort_by_key(|a| row_key(a, "fingerprint_sha256"));
    rotated.sort_by(|a, b| {
        (row_key(a, "subject_der_sha256"), row_key(a, "to"))
            .cmp(&(row_key(b, "subject_der_sha256"), row_key(b, "to")))
    });

    Ok(JsonValue::obj(vec![
        ("added", JsonValue::Array(added_left)),
        ("removed", JsonValue::Array(removed_sorted)),
        ("rotated", JsonValue::Array(rotated)),
    ]))
}
