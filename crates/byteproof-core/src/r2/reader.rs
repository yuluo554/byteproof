//! Read-only artifact loader (port of `byteproof/pack/reader.py`).
//!
//! Reads bytes, extracts container facts, verifies `RECORD`; never decides
//! acceptance (that is the organs' and the profile's job).

use super::contract::{breach, input};
use super::zip::ZipArchive;
use organ_core::exit::OrganError;
use organ_core::io::py_os_error;
use organ_core::json::JsonValue;
use sha2::{Digest, Sha256};

pub const SUPPORTED_FORMATS: [&str; 2] = ["wheel", "zip"];
pub const READER_ID: &str = "python-zipfile";
/// `"%d.%d.%d" % sys.version_info[:3]` of the legacy oracle on this machine.
pub const READER_VERSION: &str = "3.14.5";
pub const READER_IMPLEMENTATION: &str = "CPython";
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn compression_name(compress_type: u16) -> String {
    match compress_type {
        0 => "stored".to_string(),
        8 => "deflate".to_string(),
        12 => "bzip2".to_string(),
        14 => "lzma".to_string(),
        other => format!("unknown-{}", other),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

pub fn file_sha256(path: &str) -> Result<String, OrganError> {
    let bytes = std::fs::read(path).map_err(|e| py_os_error(path, &e))?;
    Ok(sha256_hex(&bytes))
}

// ------------------------------------------------------------------ format
pub fn detect_format(filename: &str) -> Option<&'static str> {
    let lowered = filename.to_lowercase();
    if lowered.ends_with(".whl") {
        return Some("wheel");
    }
    if lowered.ends_with(".zip") {
        return Some("zip");
    }
    if lowered.ends_with(".tar.gz") || lowered.ends_with(".tgz") {
        return Some("tar.gz");
    }
    if lowered.ends_with(".tar") {
        return Some("tar");
    }
    None
}

/// `os.path.basename` on Windows (both separators, `Path.name` ignores a trailing slash).
pub fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let trimmed = if trimmed.is_empty() { path } else { trimmed };
    if trimmed == "/" || trimmed == "\\" {
        return String::new();
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

// -------------------------------------------------------------------- limits
#[derive(Debug, Clone)]
pub struct Limits {
    pub pairs: Vec<(String, JsonValue)>,
}

impl Limits {
    pub fn defaults() -> Limits {
        Limits {
            pairs: vec![
                ("max_entries".to_string(), JsonValue::Int(10000)),
                (
                    "max_entry_bytes".to_string(),
                    JsonValue::Int(64 * 1024 * 1024),
                ),
                (
                    "max_total_bytes".to_string(),
                    JsonValue::Int(256 * 1024 * 1024),
                ),
            ],
        }
    }
    /// `dict(limits)`: copy in insertion order.
    pub fn from_json(value: &JsonValue) -> Limits {
        match value.as_object() {
            Some(pairs) => Limits {
                pairs: pairs.to_vec(),
            },
            None => Limits::defaults(),
        }
    }
    pub fn get_i64(&self, key: &str) -> i64 {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_i64())
            .unwrap_or(0)
    }
    pub fn to_json(&self) -> JsonValue {
        JsonValue::Object(self.pairs.clone())
    }
}

// ------------------------------------------------------------------- reading
#[derive(Debug, Clone)]
pub struct ReadingEntry {
    pub path: String,
    pub kind: String,
    pub index: usize,
    pub size_bytes: u64,
    pub sha256: String,
    pub data: Vec<u8>,
    pub facts: Vec<(String, JsonValue)>,
}

#[derive(Clone)]
pub struct Reading {
    pub format: String,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub sha256_after: String,
    pub entries_total: usize,
    pub entries: Vec<ReadingEntry>,
    pub unread_regions: Vec<JsonValue>,
    pub unsupported: Vec<JsonValue>,
    pub compression_counts: Vec<(String, u64)>,
    pub uncompressed_bytes_read: u64,
    pub record: Option<JsonValue>,
    pub coverage_status: String,
    pub limits: Limits,
}

fn unsafe_path(path: &str) -> bool {
    let candidate = match path.strip_suffix('/') {
        Some(head) => head,
        None => path,
    };
    if candidate.is_empty() {
        return true;
    }
    if candidate.starts_with('/') || candidate.contains('\\') || candidate.contains(':') {
        return true;
    }
    candidate
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

fn kind_of(name: &str, external_attr: u32) -> &'static str {
    if name.ends_with('/') {
        return "dir";
    }
    let mode = external_attr >> 16;
    if mode & 0o170000 == 0o120000 {
        "symlink"
    } else {
        "file"
    }
}

fn mtime_string(dt: (u16, u16, u16, u16, u16, u16)) -> String {
    let (year, month, day, hour, minute, second) = dt;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        year, month, day, hour, minute, second
    )
}

fn entry_facts(facts: &[(&str, JsonValue)]) -> Vec<(String, JsonValue)> {
    facts
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

pub fn read_entries(path: &str, limits: Option<&Limits>) -> Result<Reading, OrganError> {
    let limits = match limits {
        Some(l) => l.clone(),
        None => Limits::defaults(),
    };
    let filename = base_name(path);
    let fmt = match detect_format(&filename) {
        Some(f) => f,
        None => {
            return Err(input(format!(
                "无法按文件名判定工件格式（支持 .whl/.zip）：{}",
                filename
            )))
        }
    };
    if !SUPPORTED_FORMATS.contains(&fmt) {
        return Err(input(format!(
            "本批读取器只支持 wheel/zip；{} 读取器属 R2.1b+",
            fmt
        )));
    }
    let source = std::path::Path::new(path);
    if !source.is_file() {
        return Err(input(format!("工件不存在或不是文件：{}", path)));
    }
    let size_bytes = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    if size_bytes < 1 {
        return Err(input(format!("工件为空文件：{}", path)));
    }
    let sha_before = file_sha256(path)?;

    let archive = match ZipArchive::open(path) {
        Ok(a) => a,
        Err(err) => {
            return Err(input(format!(
                "工件不是可读 zip/wheel 容器：{}",
                err.message
            )))
        }
    };

    let max_entries = limits.get_i64("max_entries");
    let max_entry_bytes = limits.get_i64("max_entry_bytes");
    let max_total_bytes = limits.get_i64("max_total_bytes");

    let mut entries: Vec<ReadingEntry> = Vec::new();
    let mut unread: Vec<JsonValue> = Vec::new();
    let mut unsupported: Vec<JsonValue> = Vec::new();
    let mut compression_counts: Vec<(String, u64)> = Vec::new();
    let mut total_bytes_read: u64 = 0;
    let entries_total = archive.entries.len();
    let mut total_budget_hit = false;
    let mut seen_paths: Vec<String> = Vec::new();

    if entries_total as i64 > max_entries {
        unsupported.push(JsonValue::obj(vec![
            ("kind", JsonValue::str("entries_over_limit")),
            (
                "detail",
                JsonValue::str(format!(
                    "entries_total={} > max_entries={}",
                    entries_total, max_entries
                )),
            ),
        ]));
    }
    for (index, info) in archive.entries.iter().enumerate() {
        let raw_name = info.name.clone();
        if unsafe_path(&raw_name) {
            unsupported.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("unsafe_entry_path")),
                ("path", JsonValue::str(raw_name.clone())),
            ]));
            continue;
        }
        let entry_path = match raw_name.strip_suffix('/') {
            Some(head) => head.to_string(),
            None => raw_name.clone(),
        };
        if seen_paths.iter().any(|p| p == &entry_path) {
            unsupported.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("duplicate_entry_path")),
                ("path", JsonValue::str(entry_path.clone())),
            ]));
            continue;
        }
        seen_paths.push(entry_path.clone());
        let kind = kind_of(&raw_name, info.external_attr);
        let compression = compression_name(info.compress_type);
        match compression_counts
            .iter_mut()
            .find(|(name, _)| name == &compression)
        {
            Some(slot) => slot.1 += 1,
            None => compression_counts.push((compression.clone(), 1)),
        }
        if total_budget_hit {
            unread.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("total_over_budget")),
                ("path", JsonValue::str(entry_path.clone())),
                ("detail", JsonValue::str("读取已超 max_total_bytes")),
            ]));
            continue;
        }
        if entries_total as i64 > max_entries {
            unread.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("entries_over_limit")),
                ("path", JsonValue::str(entry_path.clone())),
                ("detail", JsonValue::str("entries_total 超 max_entries")),
            ]));
            continue;
        }
        if info.flag_bits & 0x1 != 0 {
            unsupported.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("encrypted_entry")),
                ("path", JsonValue::str(entry_path.clone())),
            ]));
            continue;
        }
        if ![0u16, 8, 12, 14].contains(&info.compress_type) {
            unsupported.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("unknown_compression")),
                ("path", JsonValue::str(entry_path.clone())),
                ("detail", JsonValue::str(compression.clone())),
            ]));
            continue;
        }
        if kind != "dir" && info.file_size as i64 > max_entry_bytes {
            unread.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("entry_over_limit")),
                ("path", JsonValue::str(entry_path.clone())),
                (
                    "detail",
                    JsonValue::str(format!(
                        "declared={} > max_entry_bytes={}",
                        info.file_size, max_entry_bytes
                    )),
                ),
            ]));
            continue;
        }
        if kind != "dir" && (total_bytes_read as i64 + info.file_size as i64) > max_total_bytes {
            total_budget_hit = true;
            unread.push(JsonValue::obj(vec![
                ("kind", JsonValue::str("total_over_budget")),
                ("path", JsonValue::str(entry_path.clone())),
                ("detail", JsonValue::str("declared 超过 max_total_bytes")),
            ]));
            continue;
        }
        let data: Vec<u8>;
        let actual: u64;
        if kind == "dir" {
            data = Vec::new();
            actual = 0;
        } else {
            match archive.read_member(index) {
                Err(err) => {
                    unread.push(JsonValue::obj(vec![
                        ("kind", JsonValue::str("read_error")),
                        ("path", JsonValue::str(entry_path.clone())),
                        (
                            "detail",
                            JsonValue::str(format!("{}: {}", err.name, err.message)),
                        ),
                    ]));
                    continue;
                }
                Ok(bytes) => {
                    let len = bytes.len() as u64;
                    if len as i64 > max_entry_bytes {
                        unread.push(JsonValue::obj(vec![
                            ("kind", JsonValue::str("entry_over_limit")),
                            ("path", JsonValue::str(entry_path.clone())),
                            (
                                "detail",
                                JsonValue::str(format!(
                                    "actual > max_entry_bytes={}",
                                    max_entry_bytes
                                )),
                            ),
                        ]));
                        continue;
                    }
                    if (total_bytes_read as i64 + len as i64) > max_total_bytes {
                        total_budget_hit = true;
                        unread.push(JsonValue::obj(vec![
                            ("kind", JsonValue::str("total_over_budget")),
                            ("path", JsonValue::str(entry_path.clone())),
                            ("detail", JsonValue::str("actual 超过 max_total_bytes")),
                        ]));
                        continue;
                    }
                    data = bytes;
                    actual = len;
                }
            }
        }
        total_bytes_read += actual;
        let digest = if kind == "dir" {
            EMPTY_SHA256.to_string()
        } else {
            sha256_hex(&data)
        };
        let facts = entry_facts(&[
            ("zip.compress_type", JsonValue::str(compression.clone())),
            (
                "zip.compress_size",
                JsonValue::Int(info.compress_size as i64),
            ),
            ("zip.crc32", JsonValue::str(format!("{:08x}", info.crc32))),
            (
                "zip.create_system",
                JsonValue::Int(info.create_system as i64),
            ),
            (
                "zip.external_attr",
                JsonValue::str(format!("{:08x}", info.external_attr)),
            ),
            ("zip.flag_bits", JsonValue::Int(info.flag_bits as i64)),
            ("zip.mtime", JsonValue::str(mtime_string(info.date_time))),
        ]);
        entries.push(ReadingEntry {
            path: entry_path,
            kind: kind.to_string(),
            index,
            size_bytes: actual,
            sha256: digest,
            data,
            facts,
        });
    }

    entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));

    let mut record: Option<JsonValue> = None;
    if fmt == "wheel" {
        let rec = verify_record(&entries);
        if let Some(mismatches) = rec
            .get("wheel.record_mismatches")
            .and_then(|v| v.as_array())
        {
            for mismatch in mismatches {
                let path_text = match mismatch.get("path").and_then(|v| v.as_str()) {
                    Some(p) if !p.is_empty() => p.to_string(),
                    _ => "<record>".to_string(),
                };
                let reason = mismatch
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                unread.push(JsonValue::obj(vec![
                    ("kind", JsonValue::str("record_mismatch")),
                    ("path", JsonValue::str(path_text)),
                    ("detail", JsonValue::str(reason)),
                ]));
            }
        }
        record = Some(rec);
    }

    let sha_after = file_sha256(path)?;
    if sha_after != sha_before {
        return Err(breach(format!(
            "读取期间工件字节发生变化（只读门失败）：{} != {}",
            sha_before, sha_after
        )));
    }
    let record_verified = record
        .as_ref()
        .and_then(|r| r.get("wheel.record_verified"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let coverage_complete = unread.is_empty()
        && unsupported.is_empty()
        && entries.len() == entries_total
        && (fmt != "wheel" || (record.is_some() && record_verified));
    Ok(Reading {
        format: fmt.to_string(),
        filename,
        size_bytes,
        sha256: sha_before,
        sha256_after: sha_after,
        entries_total,
        entries,
        unread_regions: unread,
        unsupported,
        compression_counts,
        uncompressed_bytes_read: total_bytes_read,
        record,
        coverage_status: if coverage_complete {
            "complete".to_string()
        } else {
            "incomplete".to_string()
        },
        limits,
    })
}

// ------------------------------------------------------------- RECORD verify
fn record_path_ok(path: &str) -> bool {
    let suffix = ".dist-info/RECORD";
    match path.strip_suffix(suffix) {
        Some(prefix) => !prefix.is_empty() && !prefix.contains('/'),
        None => false,
    }
}

/// Minimal Python `csv.reader` for `RECORD` (comma, double quote escapes).
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if in_quotes {
            if c == '"' {
                if chars.get(i + 1) == Some(&'"') {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            field.push(c);
            i += 1;
            continue;
        }
        if c == '"' && !field_started && field.is_empty() {
            in_quotes = true;
            field_started = true;
            i += 1;
            continue;
        }
        if c == ',' {
            row.push(std::mem::take(&mut field));
            field_started = false;
            i += 1;
            continue;
        }
        if c == '\r' || c == '\n' {
            if c == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 2;
            } else {
                i += 1;
            }
            row.push(std::mem::take(&mut field));
            field_started = false;
            if !(row.is_empty() || (row.len() == 1 && row[0].is_empty())) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
            continue;
        }
        field.push(c);
        field_started = true;
        i += 1;
    }
    if field_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn b64url_sha(hex_sha: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes: Vec<u8> = Vec::with_capacity(32);
    let raw = hex_sha.as_bytes();
    let mut i = 0usize;
    while i + 1 < raw.len() {
        let hi = (raw[i] as char).to_digit(16).unwrap_or(0);
        let lo = (raw[i + 1] as char).to_digit(16).unwrap_or(0);
        bytes.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    let mut out = String::new();
    let mut pos = 0usize;
    while pos + 3 <= bytes.len() {
        let n =
            ((bytes[pos] as u32) << 16) | ((bytes[pos + 1] as u32) << 8) | (bytes[pos + 2] as u32);
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
        out.push(ALPHABET[(n & 63) as usize] as char);
        pos += 3;
    }
    let rest = bytes.len() - pos;
    if rest == 1 {
        let n = (bytes[pos] as u32) << 16;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
    } else if rest == 2 {
        let n = ((bytes[pos] as u32) << 16) | ((bytes[pos + 1] as u32) << 8);
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
    }
    out
}

fn py_int_parse(text: &str) -> Option<i128> {
    let trimmed = text.trim_matches(|c: char| {
        c == ' ' || c == '\t' || c == '\n' || c == '\r' || ('\u{1c}'..='\u{1f}').contains(&c)
    });
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|c| *c != '_').collect();
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<i128>().ok()
}

fn push_mismatch(mismatches: &mut Vec<JsonValue>, path: &str, reason: &str) {
    mismatches.push(JsonValue::obj(vec![
        ("path", JsonValue::str(path.to_string())),
        ("reason", JsonValue::str(reason.to_string())),
    ]));
}

pub fn verify_record(entries: &[ReadingEntry]) -> JsonValue {
    let record_paths: Vec<&ReadingEntry> =
        entries.iter().filter(|e| record_path_ok(&e.path)).collect();
    let mut mismatches: Vec<JsonValue> = Vec::new();
    let mut rows: u64 = 0;
    if record_paths.len() != 1 {
        let reason = if record_paths.is_empty() {
            "record_missing"
        } else {
            "record_multiple"
        };
        push_mismatch(&mut mismatches, "<record>", reason);
        return JsonValue::obj(vec![
            ("wheel.record_rows", JsonValue::Int(0)),
            ("wheel.record_verified", JsonValue::Bool(false)),
            ("wheel.record_mismatches", JsonValue::Array(mismatches)),
        ]);
    }
    let record_entry = record_paths[0];
    let record_path = record_entry.path.clone();
    let dist_info = record_path.split('/').next().unwrap_or("").to_string();
    let text = match std::str::from_utf8(&record_entry.data) {
        Ok(t) => t.to_string(),
        Err(_) => {
            push_mismatch(&mut mismatches, &record_path, "record_undecodable");
            return JsonValue::obj(vec![
                ("wheel.dist_info", JsonValue::str(dist_info)),
                ("wheel.record_path", JsonValue::str(record_path)),
                ("wheel.record_rows", JsonValue::Int(0)),
                ("wheel.record_verified", JsonValue::Bool(false)),
                ("wheel.record_mismatches", JsonValue::Array(mismatches)),
            ]);
        }
    };

    let mut seen_rows: Vec<String> = Vec::new();
    for raw_row in csv_rows(&text) {
        let row: Vec<String> = raw_row
            .iter()
            .map(|c| {
                c.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
                    .to_string()
            })
            .collect();
        if row.is_empty() || row.iter().all(|c| c.is_empty()) {
            continue;
        }
        rows += 1;
        if row.len() < 3 {
            let first = row.first().cloned().unwrap_or_default();
            let path = if first.is_empty() {
                record_path.clone()
            } else {
                first
            };
            push_mismatch(&mut mismatches, &path, "row_malformed");
            continue;
        }
        let row_path = row[0].clone();
        let hash_field = row[1].clone();
        let size_field = row[2].clone();
        if seen_rows.iter().any(|p| p == &row_path) {
            push_mismatch(&mut mismatches, &row_path, "row_duplicate_path");
            continue;
        }
        seen_rows.push(row_path.clone());
        let entry = entries.iter().find(|e| e.path == row_path);
        let entry = match entry {
            Some(e) => e,
            None => {
                push_mismatch(&mut mismatches, &row_path, "row_path_missing");
                continue;
            }
        };
        if hash_field.is_empty() && size_field.is_empty() {
            if row_path != record_path {
                push_mismatch(&mut mismatches, &row_path, "row_hash_missing");
            }
            continue;
        }
        if !hash_field.starts_with("sha256=") {
            push_mismatch(&mut mismatches, &row_path, "row_hash_unsupported");
            continue;
        }
        let expected = hash_field["sha256=".len()..].trim_end_matches('=');
        let actual = b64url_sha(&entry.sha256);
        if expected != actual {
            push_mismatch(&mut mismatches, &row_path, "row_hash_mismatch");
            continue;
        }
        let declared = match py_int_parse(&size_field) {
            Some(v) => v,
            None => {
                push_mismatch(&mut mismatches, &row_path, "row_size_malformed");
                continue;
            }
        };
        if declared != entry.size_bytes as i128 {
            push_mismatch(&mut mismatches, &row_path, "row_size_mismatch");
        }
    }
    for entry in entries {
        if entry.kind != "file" {
            continue;
        }
        if !seen_rows.iter().any(|p| p == &entry.path) {
            push_mismatch(&mut mismatches, &entry.path, "entry_not_in_record");
        }
    }
    JsonValue::obj(vec![
        ("wheel.dist_info", JsonValue::str(dist_info)),
        ("wheel.record_path", JsonValue::str(record_path)),
        ("wheel.record_rows", JsonValue::Int(rows as i64)),
        (
            "wheel.record_verified",
            JsonValue::Bool(mismatches.is_empty()),
        ),
        ("wheel.record_mismatches", JsonValue::Array(mismatches)),
    ])
}

// ----------------------------------------------------------- manifest builder
pub fn reader_identity(sha_before: &str, sha_after: &str) -> JsonValue {
    JsonValue::obj(vec![
        ("id", JsonValue::str(READER_ID)),
        ("version", JsonValue::str(READER_VERSION)),
        ("implementation", JsonValue::str(READER_IMPLEMENTATION)),
        ("mode", JsonValue::str("read-only")),
        ("artifact_sha256_before", JsonValue::str(sha_before)),
        ("artifact_sha256_after", JsonValue::str(sha_after)),
        ("artifact_unchanged", JsonValue::Bool(true)),
    ])
}

pub fn build_manifest(
    reading: &Reading,
    delivery_id: &str,
    source_label: Option<&str>,
    build_command: Option<&str>,
) -> JsonValue {
    let fmt = reading.format.as_str();
    let artifact_sha = reading.sha256.as_str();
    let mut counts: Vec<(String, u64)> = reading.compression_counts.clone();
    counts.sort_by(|a, b| a.0.cmp(&b.0));
    let mut format_facts: Vec<(String, JsonValue)> = vec![
        (
            "zip.entry_count".to_string(),
            JsonValue::Int(reading.entries_total as i64),
        ),
        (
            "zip.compression_counts".to_string(),
            JsonValue::Object(
                counts
                    .iter()
                    .map(|(k, v)| (k.clone(), JsonValue::Int(*v as i64)))
                    .collect(),
            ),
        ),
    ];
    if let Some(record) = &reading.record {
        if let Some(pairs) = record.as_object() {
            for (k, v) in pairs {
                match format_facts.iter_mut().find(|(name, _)| name == k) {
                    Some(slot) => slot.1 = v.clone(),
                    None => format_facts.push((k.clone(), v.clone())),
                }
            }
        }
    }
    let entries: Vec<JsonValue> = reading
        .entries
        .iter()
        .map(|entry| {
            JsonValue::obj(vec![
                (
                    "id",
                    JsonValue::str(format!("{}:{}!/{}", fmt, artifact_sha, entry.path)),
                ),
                ("path", JsonValue::str(entry.path.clone())),
                ("kind", JsonValue::str(entry.kind.clone())),
                ("size_bytes", JsonValue::Int(entry.size_bytes as i64)),
                ("sha256", JsonValue::str(entry.sha256.clone())),
                ("facts", JsonValue::Object(entry.facts.clone())),
            ])
        })
        .collect();
    let source_text = match source_label {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => format!("artifact:{}", reading.filename),
    };
    let build_text = match build_command {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => "<not-recorded>".to_string(),
    };
    JsonValue::obj(vec![
        ("schema", JsonValue::str(super::contract::MANIFEST_SCHEMA)),
        ("delivery_id", JsonValue::str(delivery_id.to_string())),
        ("real_artifact", JsonValue::Bool(true)),
        (
            "derived_from",
            JsonValue::obj(vec![
                ("source", JsonValue::str(source_text)),
                ("build_command", JsonValue::str(build_text)),
                ("wheel_filename", JsonValue::str(reading.filename.clone())),
            ]),
        ),
        (
            "artifact",
            JsonValue::obj(vec![
                ("filename", JsonValue::str(reading.filename.clone())),
                ("format", JsonValue::str(fmt.to_string())),
                ("size_bytes", JsonValue::Int(reading.size_bytes as i64)),
                ("sha256", JsonValue::str(artifact_sha.to_string())),
            ]),
        ),
        (
            "reader",
            reader_identity(&reading.sha256, &reading.sha256_after),
        ),
        ("format_facts", JsonValue::Object(format_facts)),
        (
            "coverage",
            JsonValue::obj(vec![
                ("status", JsonValue::str(reading.coverage_status.clone())),
                (
                    "entries_total",
                    JsonValue::Int(reading.entries_total as i64),
                ),
                ("entries_read", JsonValue::Int(entries.len() as i64)),
                (
                    "uncompressed_bytes_read",
                    JsonValue::Int(reading.uncompressed_bytes_read as i64),
                ),
                (
                    "unread_regions",
                    JsonValue::Array(reading.unread_regions.clone()),
                ),
                ("unsupported", JsonValue::Array(reading.unsupported.clone())),
                ("limits", reading.limits.to_json()),
            ]),
        ),
        ("entries", JsonValue::Array(entries)),
    ])
}
