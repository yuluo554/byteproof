//! Organ \`artifact-drift\`: two produced artifacts -> defect ledger.
//!
//! 1:1 port of \`src/byteproof/auditors/artifact_drift/{spec,align,attribute,audit}.py\`:
//! structural alignment (SAME/ADDED/REMOVED/RENAMED) -> T1–T12 attribution ->
//! residue bytes -> minimal cause set -> budget gate.

use crate::records::{rec, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, JsonValue};
use organ_core::ledger::Record;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const T1: &str = "T1";
const T2: &str = "T2";
const T3: &str = "T3";
const T4: &str = "T4";
const T5: &str = "T5";
const T6: &str = "T6";
const T7: &str = "T7";
const T8: &str = "T8";
const T9: &str = "T9";
const T10: &str = "T10";
const T11: &str = "T11";
const T12: &str = "T12";

const RULE_IDS: [&str; 12] = [T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12];
const METADATA_RULES: [&str; 11] = [T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11];

const RULE_UNBUDGETED: &str = "drift-unbudgeted";
const RULE_CAUSE: &str = "drift-cause";

const STATUS_SAME: &str = "SAME";
const STATUS_ADDED: &str = "ADDED";
const STATUS_REMOVED: &str = "REMOVED";
const STATUS_RENAMED: &str = "RENAMED";

const KIND_FILE: &str = "file";
const KIND_DIR: &str = "dir";
const KINDS: [&str; 3] = [KIND_FILE, KIND_DIR, "symlink"];

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn rule_diff(rule: &str) -> String {
    format!("drift-{}", rule.to_lowercase())
}

fn verdict_for(rule_id: &str) -> &'static str {
    if rule_id == "drift-t12" || rule_id == RULE_UNBUDGETED {
        ERROR
    } else if rule_id == RULE_CAUSE {
        INFO
    } else {
        WARN
    }
}

fn message_for(rule: &str) -> &'static str {
    match rule {
        "T1" => "归档 mtime 差异（构建时刻痕迹，可归一化）",
        "T2" => "属主/属组差异（构建环境身份，可归一化）",
        "T3" => "权限位差异（可归一化）",
        "T4" => "两侧公共根前缀不同（先于逐条目比对）",
        "T5" => "归档内条目顺序不同（条目集合与哈希一致）",
        "T6" => "gzip 头（xfl/os）差异（可归一化）",
        "T7" => "容器头差异（raw header / zip create_system，可归一化）",
        "T8" => "编译器注释/生产者字符串差异（可归一化）",
        "T9" => "build-id / 调试节差异（可归一化）",
        "T10" => "签名节差异（可归一化）",
        "T11" => "编译目录（comp_dir）差异（可归一化）",
        _ => "归一化后仍有内容字节差异（残留）",
    }
}

// ---------------------------------------------------------------------------
// Python helpers
// ---------------------------------------------------------------------------
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// Python \`int(str)\` (base 10) — \`None\` mirrors \`ValueError\`/\`TypeError\`.
fn py_int_value(s: &str) -> Option<i128> {
    let trimmed = py_strip(s);
    let cs: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    let neg = if i < cs.len() && cs[i] == '-' {
        i += 1;
        true
    } else if i < cs.len() && cs[i] == '+' {
        i += 1;
        false
    } else {
        false
    };
    let mut digits = String::new();
    let mut last_digit = false;
    while i < cs.len() {
        let c = cs[i];
        if c.is_ascii_digit() {
            digits.push(c);
            last_digit = true;
            i += 1;
        } else if c == '_' && last_digit && i + 1 < cs.len() && cs[i + 1].is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    if digits.is_empty() || i != cs.len() {
        return None;
    }
    let value: i128 = digits.parse().ok()?;
    Some(if neg { -value } else { value })
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut text = String::with_capacity(64);
    for byte in out.iter() {
        text.push_str(&format!("{:02x}", byte));
    }
    text
}

// ---------------------------------------------------------------------------
// align.py
// ---------------------------------------------------------------------------
#[derive(Clone)]
struct Entry {
    path: String,
    kind: &'static str,
    index: String,
    data: Vec<u8>,
    facts: BTreeMap<String, String>,
    sha256: String,
}

fn normalize_entry(raw: &JsonValue, side: &str) -> Result<Entry, OrganError> {
    if raw.as_object().is_none() {
        return Err(OrganError::value_error(format!(
            "{}.entries 的每一项必须是对象",
            side
        )));
    }
    let path = match raw.get("path").and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => {
            return Err(OrganError::value_error(format!(
                "{}.entries[].path 必须是字符串",
                side
            )))
        }
    };
    let kind = match raw.get("kind") {
        None => KIND_FILE,
        Some(v) => match v.as_str().and_then(|k| KINDS.iter().copied().find(|x| *x == k)) {
            Some(k) => k,
            None => {
                return Err(OrganError::value_error(format!(
                    "{}.entries[].kind 必须是 {}",
                    side,
                    KINDS.join("/")
                )))
            }
        },
    };
    let index = match raw.get("index") {
        None | Some(JsonValue::Null) => "-1".to_string(),
        Some(JsonValue::Bool(_)) => {
            return Err(OrganError::value_error(format!(
                "{}.entries[].index 必须是整数",
                side
            )))
        }
        Some(JsonValue::Int(i)) => i.to_string(),
        Some(JsonValue::BigInt(s)) => s.clone(),
        Some(_) => {
            return Err(OrganError::value_error(format!(
                "{}.entries[].index 必须是整数",
                side
            )))
        }
    };
    let data: Vec<u8> = match raw.get("data") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::Str(s)) => s.as_bytes().to_vec(),
        Some(_) => return Err(OrganError::value_error("entry.data 必须是字符串或字节")),
    };
    let mut facts: BTreeMap<String, String> = BTreeMap::new();
    if let Some(facts_val) = raw.get("facts") {
        if facts_val.truthy() {
            match facts_val.as_object() {
                Some(pairs) => {
                    for (key, value) in pairs {
                        match value.as_str() {
                            Some(v) => {
                                facts.insert(key.clone(), v.to_string());
                            }
                            None => {
                                return Err(OrganError::value_error(format!(
                                    "{}.entries[].facts 的键值必须是字符串",
                                    side
                                )))
                            }
                        }
                    }
                }
                None => {
                    return Err(OrganError::value_error(format!(
                        "{}.entries[].facts 必须是对象",
                        side
                    )))
                }
            }
        }
    }
    let data = if kind == KIND_DIR { Vec::new() } else { data };
    let sha256 = if kind == KIND_DIR {
        EMPTY_SHA256.to_string()
    } else {
        sha256_hex(&data)
    };
    Ok(Entry {
        path,
        kind,
        index,
        data,
        facts,
        sha256,
    })
}

fn normalize_side(side: Option<&JsonValue>, label: &str) -> Result<Vec<Entry>, OrganError> {
    let side = match side {
        Some(v) if v.as_object().is_some() => v,
        _ => {
            return Err(OrganError::value_error(format!("{} 必须是对象", label)));
        }
    };
    let entries = match side.get("entries").and_then(|v| v.as_array()) {
        Some(items) => items,
        None => {
            return Err(OrganError::value_error(format!(
                "{}.entries 必须是列表",
                label
            )))
        }
    };
    let mut out = Vec::with_capacity(entries.len());
    for raw in entries {
        out.push(normalize_entry(raw, label)?);
    }
    Ok(out)
}

struct Row {
    relpath: String,
    status: &'static str,
    sha256: String,
}

struct AlignCounts {
    same: usize,
    added: usize,
    removed: usize,
    renamed: usize,
}

impl AlignCounts {
    fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("SAME", JsonValue::Int(self.same as i64)),
            ("ADDED", JsonValue::Int(self.added as i64)),
            ("REMOVED", JsonValue::Int(self.removed as i64)),
            ("RENAMED", JsonValue::Int(self.renamed as i64)),
        ])
    }
}

fn align(left_entries: &[Entry], right_entries: &[Entry]) -> (Vec<Row>, AlignCounts) {
    let mut left: BTreeMap<&str, &Entry> = BTreeMap::new();
    for entry in left_entries {
        left.insert(entry.path.as_str(), entry);
    }
    let mut right: BTreeMap<&str, &Entry> = BTreeMap::new();
    for entry in right_entries {
        right.insert(entry.path.as_str(), entry);
    }

    let mut rows: Vec<Row> = Vec::new();
    let mut removed_only: Vec<&Entry> = Vec::new();
    let mut added_only: Vec<&Entry> = Vec::new();
    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for path in left.keys() {
        all_paths.insert(path);
    }
    for path in right.keys() {
        all_paths.insert(path);
    }
    for path in all_paths {
        let le = left.get(path).copied();
        let re = right.get(path).copied();
        match (le, re) {
            (Some(l), Some(r)) if l.kind == r.kind => rows.push(Row {
                relpath: path.to_string(),
                status: STATUS_SAME,
                sha256: r.sha256.clone(),
            }),
            (Some(l), Some(r)) => {
                rows.push(Row {
                    relpath: path.to_string(),
                    status: STATUS_REMOVED,
                    sha256: l.sha256.clone(),
                });
                rows.push(Row {
                    relpath: path.to_string(),
                    status: STATUS_ADDED,
                    sha256: r.sha256.clone(),
                });
            }
            (Some(l), None) => removed_only.push(l),
            (None, Some(r)) => added_only.push(r),
            (None, None) => {}
        }
    }

    let mut left_hash: HashMap<&str, usize> = HashMap::new();
    for entry in left.values() {
        *left_hash.entry(entry.sha256.as_str()).or_insert(0) += 1;
    }
    let mut right_hash: HashMap<&str, usize> = HashMap::new();
    for entry in right.values() {
        *right_hash.entry(entry.sha256.as_str()).or_insert(0) += 1;
    }

    let mut by_hash: HashMap<&str, &Entry> = HashMap::new();
    for entry in &removed_only {
        if left_hash.get(entry.sha256.as_str()).copied().unwrap_or(0) == 1 {
            by_hash.insert(entry.sha256.as_str(), entry);
        }
    }
    let mut consumed: HashSet<&str> = HashSet::new();
    let mut absorbed: HashSet<&str> = HashSet::new();
    for re in &added_only {
        let sha = re.sha256.as_str();
        if right_hash.get(sha).copied().unwrap_or(0) != 1
            || left_hash.get(sha).copied().unwrap_or(0) != 1
        {
            continue;
        }
        let le = match by_hash.get(sha) {
            Some(e) => *e,
            None => continue,
        };
        consumed.insert(le.path.as_str());
        absorbed.insert(re.path.as_str());
        rows.push(Row {
            relpath: re.path.clone(),
            status: STATUS_RENAMED,
            sha256: re.sha256.clone(),
        });
        by_hash.remove(sha);
    }

    for le in &removed_only {
        if consumed.contains(le.path.as_str()) {
            continue;
        }
        rows.push(Row {
            relpath: le.path.clone(),
            status: STATUS_REMOVED,
            sha256: le.sha256.clone(),
        });
    }
    for re in &added_only {
        if absorbed.contains(re.path.as_str()) {
            continue;
        }
        rows.push(Row {
            relpath: re.path.clone(),
            status: STATUS_ADDED,
            sha256: re.sha256.clone(),
        });
    }

    rows.sort_by(|a, b| {
        a.relpath
            .as_bytes()
            .cmp(b.relpath.as_bytes())
            .then_with(|| a.status.cmp(b.status))
            .then_with(|| a.sha256.cmp(&b.sha256))
    });
    let counts = AlignCounts {
        same: rows.iter().filter(|r| r.status == STATUS_SAME).count(),
        added: rows.iter().filter(|r| r.status == STATUS_ADDED).count(),
        removed: rows.iter().filter(|r| r.status == STATUS_REMOVED).count(),
        renamed: rows.iter().filter(|r| r.status == STATUS_RENAMED).count(),
    };
    (rows, counts)
}

fn common_dir_prefix(paths: &[&str]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let segments: Vec<&str> = paths[0].split('/').collect();
    let mut prefix: Vec<&str> = Vec::new();
    for index in 0..segments.len().saturating_sub(1) {
        for path in paths {
            let parts: Vec<&str> = path.split('/').collect();
            if parts.len() <= index + 1 || parts[index] != segments[index] {
                return if prefix.is_empty() {
                    String::new()
                } else {
                    format!("{}/", prefix.join("/"))
                };
            }
        }
        prefix.push(segments[index]);
    }
    if prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", prefix.join("/"))
    }
}

fn left_prefix(entries: &[Entry]) -> String {
    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    common_dir_prefix(&paths)
}

// ---------------------------------------------------------------------------
// attribute.py
// ---------------------------------------------------------------------------
fn count_diff(left: &[u8], right: &[u8]) -> usize {
    let n = left.len().min(right.len());
    let mut different = 0usize;
    for i in 0..n {
        if left[i] != right[i] {
            different += 1;
        }
    }
    different + left.len().abs_diff(right.len())
}

fn section_of(key: &str) -> Option<&str> {
    let prefix = "elf.section.";
    if !key.starts_with(prefix) {
        return None;
    }
    let rest = &key[prefix.len()..];
    let index = rest.rfind('.')?;
    Some(&rest[..index])
}

fn zip_perm(value: &str) -> i128 {
    match py_int_value(value) {
        Some(v) => (v >> 16) & 0o7777,
        None => 0,
    }
}

fn zip_other(value: &str) -> i128 {
    match py_int_value(value) {
        Some(v) => v & !(0o7777i128 << 16),
        None => 0,
    }
}

fn classify_fact(
    key: &str,
    left_value: &str,
    right_value: &str,
    left_present: bool,
    right_present: bool,
) -> (&'static str, bool, bool) {
    if let Some(section) = section_of(key) {
        if left_present != right_present {
            if section == ".sig" {
                return (T10, false, false);
            }
            if matches!(
                section,
                ".note.gnu.build-id" | ".debug_info" | ".debug_abbrev" | ".debug_str"
            ) {
                return (T9, false, false);
            }
            if section == ".comment" {
                return (T8, false, false);
            }
            return (T12, false, false);
        }
        if section == ".sig" {
            return (T10, false, false);
        }
        if section == ".note.gnu.build-id" {
            return (T9, false, false);
        }
        return ("", false, true);
    }

    match key {
        "tar.mtime" | "zip.mtime" | "gzip.mtime" => (T1, false, false),
        "tar.uid" | "tar.gid" | "tar.uname" | "tar.gname" => (T2, false, false),
        "tar.mode" => (T3, false, false),
        "zip.external_attr" => {
            if zip_perm(left_value) != zip_perm(right_value) {
                (T3, zip_other(left_value) != zip_other(right_value), false)
            } else if zip_other(left_value) != zip_other(right_value) {
                (T7, false, false)
            } else {
                (T12, false, false)
            }
        }
        "gzip.xfl" | "gzip.os" => (T6, false, false),
        "raw_header_sha256" | "zip.create_system" => (T7, false, false),
        "elf.comment" | "elf.producer" => (T8, false, false),
        "elf.build_id" => (T9, false, false),
        "elf.comp_dir" => (T11, false, false),
        "tar.size" => ("", false, true),
        _ => (T12, false, false),
    }
}

fn explains_content(key: &str) -> bool {
    if matches!(
        key,
        "elf.comment" | "elf.producer" | "elf.build_id" | "elf.comp_dir"
    ) {
        return true;
    }
    matches!(
        section_of(key),
        Some(".sig")
            | Some(".note.gnu.build-id")
            | Some(".debug_info")
            | Some(".debug_abbrev")
            | Some(".debug_str")
            | Some(".comment")
    )
}

struct Counts {
    values: [i64; 12],
    total: i64,
}

impl Counts {
    fn new() -> Counts {
        Counts {
            values: [0; 12],
            total: 0,
        }
    }
    fn add(&mut self, rule: &str) {
        if let Some(idx) = RULE_IDS.iter().position(|r| *r == rule) {
            self.values[idx] += 1;
            self.total += 1;
        }
    }
    fn to_json(&self) -> JsonValue {
        let mut pairs: Vec<(String, JsonValue)> = Vec::new();
        for (idx, rule) in RULE_IDS.iter().enumerate() {
            pairs.push((rule.to_string(), JsonValue::Int(self.values[idx])));
        }
        pairs.push(("total".to_string(), JsonValue::Int(self.total)));
        JsonValue::obj_owned(pairs)
    }
}

struct Diff {
    path: String,
    key: String,
    rule_id: &'static str,
    left: String,
    right: String,
    bytes_delta: usize,
}

struct AttributeResult {
    counts: Counts,
    diffs: Vec<Diff>,
    residue_bytes: usize,
    notes: Vec<String>,
    minimal_cause_set: Option<Vec<&'static str>>,
}

fn view<'a>(entries: &'a [Entry], prefix: &str) -> BTreeMap<String, &'a Entry> {
    let mut map: BTreeMap<String, &'a Entry> = BTreeMap::new();
    for entry in entries {
        let key = if !prefix.is_empty() && entry.path.starts_with(prefix) {
            entry.path[prefix.len()..].to_string()
        } else {
            entry.path.clone()
        };
        map.insert(key, entry);
    }
    map
}

fn attribute(left_entries: &[Entry], right_entries: &[Entry]) -> AttributeResult {
    let lp = left_prefix(left_entries);
    let rp = left_prefix(right_entries);
    let left = view(left_entries, &lp);
    let right = view(right_entries, &rp);
    let mut counts = Counts::new();
    let mut diffs: Vec<Diff> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    if lp != rp {
        diffs.push(Diff {
            path: String::new(),
            key: "relpath.prefix".to_string(),
            rule_id: T4,
            left: lp.clone(),
            right: rp.clone(),
            bytes_delta: 0,
        });
        counts.add(T4);
    }

    let same_set = left.len() == right.len()
        && left.keys().all(|k| right.contains_key(k))
        && left
            .iter()
            .all(|(k, le)| right.get(k).map(|re| re.sha256 == le.sha256).unwrap_or(false));

    let mut overlap = false;
    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for path in left.keys() {
        all_paths.insert(path.as_str());
    }
    for path in right.keys() {
        all_paths.insert(path.as_str());
    }
    for path in all_paths {
        let le = left.get(path);
        let re = right.get(path);
        if re.is_none() {
            let le = le.unwrap();
            diffs.push(Diff {
                path: path.to_string(),
                key: "content".to_string(),
                rule_id: T12,
                left: sha256_hex(&le.data),
                right: String::new(),
                bytes_delta: le.data.len(),
            });
            counts.add(T12);
            continue;
        }
        if le.is_none() {
            let re = re.unwrap();
            diffs.push(Diff {
                path: path.to_string(),
                key: "content".to_string(),
                rule_id: T12,
                left: String::new(),
                right: sha256_hex(&re.data),
                bytes_delta: re.data.len(),
            });
            counts.add(T12);
            continue;
        }
        let le = le.unwrap();
        let re = re.unwrap();

        if same_set && le.index != re.index {
            diffs.push(Diff {
                path: path.to_string(),
                key: "index".to_string(),
                rule_id: T5,
                left: le.index.clone(),
                right: re.index.clone(),
                bytes_delta: 0,
            });
            counts.add(T5);
        }

        let mut explained = false;
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for key in le.facts.keys() {
            keys.insert(key.as_str());
        }
        for key in re.facts.keys() {
            keys.insert(key.as_str());
        }
        for key in keys {
            let left_present = le.facts.contains_key(key);
            let right_present = re.facts.contains_key(key);
            let lv = le.facts.get(key).cloned().unwrap_or_default();
            let rv = re.facts.get(key).cloned().unwrap_or_default();
            if left_present == right_present && lv == rv {
                continue;
            }
            let (rule, multi, ignore) = classify_fact(key, &lv, &rv, left_present, right_present);
            if ignore {
                continue;
            }
            if multi {
                overlap = true;
            }
            if rule != T12 && explains_content(key) {
                explained = true;
            }
            diffs.push(Diff {
                path: path.to_string(),
                key: key.to_string(),
                rule_id: rule,
                left: lv,
                right: rv,
                bytes_delta: 0,
            });
            counts.add(rule);
        }

        if le.data != re.data && !explained {
            diffs.push(Diff {
                path: path.to_string(),
                key: "content".to_string(),
                rule_id: T12,
                left: sha256_hex(&le.data),
                right: sha256_hex(&re.data),
                bytes_delta: count_diff(&le.data, &re.data),
            });
            counts.add(T12);
        }
    }

    if overlap {
        notes.push("rule_overlap".to_string());
    }
    diffs.sort_by(|a, b| {
        a.path
            .as_bytes()
            .cmp(b.path.as_bytes())
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.rule_id.cmp(b.rule_id))
    });

    let residue_bytes = residue_bytes(left_entries, right_entries);
    let minimal_cause_set = minimal_cause_set(left_entries, right_entries);
    AttributeResult {
        counts,
        diffs,
        residue_bytes,
        notes,
        minimal_cause_set,
    }
}

struct NormEntry {
    path: String,
    index: String,
    facts: BTreeMap<String, String>,
    data: Vec<u8>,
}

fn apply_facts(entry: &Entry, ops: &[&str]) -> (BTreeMap<String, String>, Vec<u8>) {
    let mut facts = entry.facts.clone();
    let mut explained = false;

    let fact_rules: [(&str, &[&str]); 8] = [
        (T1, &["tar.mtime", "zip.mtime", "gzip.mtime"]),
        (T2, &["tar.uid", "tar.gid", "tar.uname", "tar.gname"]),
        (T3, &["tar.mode", "zip.external_attr"]),
        (T6, &["gzip.xfl", "gzip.os"]),
        (T7, &["raw_header_sha256", "zip.create_system"]),
        (T8, &["elf.comment", "elf.producer"]),
        (T9, &["elf.build_id"]),
        (T11, &["elf.comp_dir"]),
    ];
    for (rule, keys) in fact_rules.iter() {
        if !ops.contains(rule) {
            continue;
        }
        for key in keys.iter() {
            if facts.contains_key(*key) {
                facts.remove(*key);
                if matches!(*rule, T8 | T9 | T11) {
                    explained = true;
                }
            }
        }
    }

    let section_rules: [(&str, &str); 6] = [
        (".comment", T8),
        (".note.gnu.build-id", T9),
        (".debug_info", T9),
        (".debug_abbrev", T9),
        (".debug_str", T9),
        (".sig", T10),
    ];
    let existing: Vec<String> = facts.keys().cloned().collect();
    for key in existing {
        let rule = section_of(&key).and_then(|sec| {
            section_rules
                .iter()
                .find(|(name, _)| *name == sec)
                .map(|(_, rule)| *rule)
        });
        if let Some(rule) = rule {
            if ops.contains(&rule) {
                facts.remove(&key);
                if matches!(rule, T8 | T9 | T10) {
                    explained = true;
                }
            }
        }
    }

    let data = if explained { Vec::new() } else { entry.data.clone() };
    if facts.contains_key("tar.size") {
        facts.insert("tar.size".to_string(), data.len().to_string());
    }
    (facts, data)
}

fn normalize_entries(entries: &[Entry], ops: &[&str], prefix: &str) -> Vec<NormEntry> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let (facts, data) = apply_facts(entry, ops);
        let mut path = entry.path.clone();
        if ops.contains(&T4) && !prefix.is_empty() && path.starts_with(prefix) {
            path = path[prefix.len()..].to_string();
        }
        let index = if ops.contains(&T5) {
            "0".to_string()
        } else {
            entry.index.clone()
        };
        out.push(NormEntry {
            path,
            index,
            facts,
            data,
        });
    }
    out
}

fn entry_stream(entry: &NormEntry) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(entry.index.as_bytes());
    out.push(0u8);
    for (key, value) in entry.facts.iter() {
        out.extend_from_slice(key.as_bytes());
        out.push(0u8);
        out.extend_from_slice(value.as_bytes());
        out.push(0x0a);
    }
    out.push(0u8);
    out.extend_from_slice(&entry.data);
    out
}

fn tree_digest(entries: &[NormEntry]) -> String {
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|a, b| entries[*a].path.as_bytes().cmp(entries[*b].path.as_bytes()));
    let mut hasher = Sha256::new();
    for idx in order {
        let entry = &entries[idx];
        hasher.update(entry.path.as_bytes());
        hasher.update([0u8]);
        hasher.update(sha256_hex(&entry_stream(entry)).as_bytes());
        hasher.update([0x0au8]);
    }
    let out = hasher.finalize();
    let mut text = String::with_capacity(64);
    for byte in out.iter() {
        text.push_str(&format!("{:02x}", byte));
    }
    text
}

fn normalized_pair(
    left_entries: &[Entry],
    right_entries: &[Entry],
    ops: &[&str],
) -> (Vec<NormEntry>, Vec<NormEntry>) {
    (
        normalize_entries(left_entries, ops, &left_prefix(left_entries)),
        normalize_entries(right_entries, ops, &left_prefix(right_entries)),
    )
}

fn combinations(n: usize, k: usize) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    if k > n {
        return out;
    }
    let mut current: Vec<usize> = (0..k).collect();
    loop {
        out.push(current.clone());
        if k == 0 {
            break;
        }
        let mut i = k;
        while i > 0 && current[i - 1] == n - k + (i - 1) {
            i -= 1;
        }
        if i == 0 {
            break;
        }
        current[i - 1] += 1;
        for j in i..k {
            current[j] = current[j - 1] + 1;
        }
    }
    out
}

fn minimal_cause_set(left_entries: &[Entry], right_entries: &[Entry]) -> Option<Vec<&'static str>> {
    for size in 0..=METADATA_RULES.len() {
        for combo in combinations(METADATA_RULES.len(), size) {
            let ops: Vec<&str> = combo.iter().map(|idx| METADATA_RULES[*idx]).collect();
            let (left_norm, right_norm) = normalized_pair(left_entries, right_entries, &ops);
            if tree_digest(&left_norm) == tree_digest(&right_norm) {
                return Some(ops);
            }
        }
    }
    None
}

fn residue_bytes(left_entries: &[Entry], right_entries: &[Entry]) -> usize {
    let ops: Vec<&str> = METADATA_RULES.iter().copied().collect();
    let (left_norm, right_norm) = normalized_pair(left_entries, right_entries, &ops);
    let mut left_map: BTreeMap<&str, &NormEntry> = BTreeMap::new();
    for entry in &left_norm {
        left_map.insert(entry.path.as_str(), entry);
    }
    let mut right_map: BTreeMap<&str, &NormEntry> = BTreeMap::new();
    for entry in &right_norm {
        right_map.insert(entry.path.as_str(), entry);
    }
    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for path in left_map.keys() {
        all_paths.insert(path);
    }
    for path in right_map.keys() {
        all_paths.insert(path);
    }
    let mut total = 0usize;
    for path in all_paths {
        match (left_map.get(path), right_map.get(path)) {
            (Some(le), Some(re)) => total += count_diff(&entry_stream(le), &entry_stream(re)),
            (Some(le), None) => total += entry_stream(le).len(),
            (None, Some(re)) => total += entry_stream(re).len(),
            (None, None) => {}
        }
    }
    total
}

// ---------------------------------------------------------------------------
// spec: params
// ---------------------------------------------------------------------------
struct Settings {
    budget: Vec<String>,
}

fn resolve_params(params: Option<&JsonValue>) -> Result<Settings, OrganError> {
    let mut budget: Vec<String> = Vec::new();
    if let Some(v) = params {
        if !v.is_null() {
            let obj = match v.as_object() {
                Some(o) => o,
                None => return Err(OrganError::value_error("params 必须是 JSON 对象")),
            };
            if !obj.is_empty() {
                let mut unknown: Vec<&str> = obj
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .filter(|k| *k != "budget")
                    .collect();
                unknown.sort_unstable();
                unknown.dedup();
                if !unknown.is_empty() {
                    return Err(OrganError::value_error(format!(
                        "未知的 params 键：{}",
                        unknown.join(", ")
                    )));
                }
                if let Some(value) = v.get("budget") {
                    let items = match value.as_array() {
                        Some(a) => a,
                        None => {
                            return Err(OrganError::value_error("params.budget 必须是列表"))
                        }
                    };
                    for item in items {
                        let known = item
                            .as_str()
                            .map(|s| METADATA_RULES.contains(&s))
                            .unwrap_or(false);
                        if !known {
                            return Err(OrganError::value_error(format!(
                                "params.budget 里的类别必须是 T1–T11：{}",
                                item.py_repr()
                            )));
                        }
                    }
                    budget = items
                        .iter()
                        .map(|item| item.as_str().unwrap_or("").to_string())
                        .collect();
                    budget.sort();
                    budget.dedup();
                }
            }
        }
    }
    Ok(Settings { budget })
}

// ---------------------------------------------------------------------------
// audit.py
// ---------------------------------------------------------------------------
fn list_repr(items: &[&str]) -> String {
    let rendered: Vec<String> = items.iter().map(|s| py_repr_str(s)).collect();
    format!("[{}]", rendered.join(", "))
}

fn add(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    message: &str,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    records.push(rec(
        basis,
        rule_id,
        verdict_for(rule_id),
        message,
        path,
        evidence,
    )?);
    Ok(())
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let settings = resolve_params(subject.get("params"))?;
    let left = normalize_side(subject.get("left"), "left")?;
    let right = normalize_side(subject.get("right"), "right")?;
    let (_rows, align_counts) = align(&left, &right);
    let result = attribute(&left, &right);

    let mut records: Vec<Record> = Vec::new();
    for diff in &result.diffs {
        let rule = diff.rule_id;
        let rule_id = rule_diff(rule);
        let path = if diff.path.is_empty() {
            "<tree>".to_string()
        } else {
            diff.path.clone()
        };
        let evidence = vec![
            ("rule_id".to_string(), JsonValue::str(rule)),
            ("key".to_string(), JsonValue::str(diff.key.clone())),
            ("left".to_string(), JsonValue::str(diff.left.clone())),
            ("right".to_string(), JsonValue::str(diff.right.clone())),
            (
                "bytes_delta".to_string(),
                JsonValue::Int(diff.bytes_delta as i64),
            ),
        ];
        add(
            &mut records,
            basis,
            &rule_id,
            message_for(rule),
            &path,
            evidence,
        )?;
    }

    let mut present: Vec<&str> = Vec::new();
    for diff in &result.diffs {
        if METADATA_RULES.contains(&diff.rule_id) && !present.contains(&diff.rule_id) {
            present.push(diff.rule_id);
        }
    }
    present.sort_unstable();
    let unbudgeted: Vec<&str> = present
        .iter()
        .copied()
        .filter(|rule| !settings.budget.iter().any(|b| b == rule))
        .collect();
    if !unbudgeted.is_empty() {
        let message = format!("差异类别不在 budget 白名单内：{}", unbudgeted.join(", "));
        let evidence = vec![
            (
                "present".to_string(),
                JsonValue::Array(present.iter().map(|r| JsonValue::str(*r)).collect()),
            ),
            (
                "budget".to_string(),
                JsonValue::Array(
                    settings
                        .budget
                        .iter()
                        .map(|b| JsonValue::str(b.clone()))
                        .collect(),
                ),
            ),
            (
                "unbudgeted".to_string(),
                JsonValue::Array(unbudgeted.iter().map(|r| JsonValue::str(*r)).collect()),
            ),
        ];
        add(
            &mut records,
            basis,
            RULE_UNBUDGETED,
            &message,
            "<tree>",
            evidence,
        )?;
    }

    let cause_text = match &result.minimal_cause_set {
        None => "无解".to_string(),
        Some(items) if items.is_empty() => "空集（完全一致）".to_string(),
        Some(items) => list_repr(items),
    };
    let cause_message = format!(
        "最小原因集：{}；残留字节：{}",
        cause_text, result.residue_bytes
    );
    let cause_evidence = vec![
        (
            "minimal_cause_set".to_string(),
            match &result.minimal_cause_set {
                None => JsonValue::Null,
                Some(items) => {
                    JsonValue::Array(items.iter().map(|r| JsonValue::str(*r)).collect())
                }
            },
        ),
        (
            "residue_bytes".to_string(),
            JsonValue::Int(result.residue_bytes as i64),
        ),
        ("counts".to_string(), result.counts.to_json()),
        ("alignment".to_string(), align_counts.to_json()),
        (
            "notes".to_string(),
            JsonValue::Array(
                result
                    .notes
                    .iter()
                    .map(|n| JsonValue::str(n.clone()))
                    .collect(),
            ),
        ),
    ];
    add(
        &mut records,
        basis,
        RULE_CAUSE,
        &cause_message,
        "<tree>",
        cause_evidence,
    )?;
    Ok(records)
}
