//! Raw byte diagnostics (`probe.py` / legacy `file`): BOM, UTF-16 misalignment,
//! ZIP central-directory names, CSV candidate codecs.
//!
//! Pure and read-only: the bytes arrive through the subject (`bytes_hex`),
//! nothing is opened, extracted or rewritten.  The `zipfile_view` /
//! `archive_sha256` / `mutates_input` section fields are computed by the Python
//! module but never surface in any record, so they are not reproduced here.

use super::codec::{self, Codec};
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;

pub const CSV_CODECS: [Codec; 3] = [Codec::Cp1252, Codec::Gbk, Codec::ShiftJis];
pub const CSV_DELIMITERS: [&str; 4] = [",", ";", "\t", "|"];

/// Longest prefix first: UTF-32LE starts with the UTF-16LE BOM.
const BOMS: [(&str, &[u8]); 5] = [
    ("utf-32-le", &[0xFF, 0xFE, 0x00, 0x00]),
    ("utf-32-be", &[0x00, 0x00, 0xFE, 0xFF]),
    ("utf-8", &[0xEF, 0xBB, 0xBF]),
    ("utf-16-le", &[0xFF, 0xFE]),
    ("utf-16-be", &[0xFE, 0xFF]),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    None,
    Csv,
    ZipNames,
    Utf16,
}

/// Validate `subject.preset` exactly like `preset not in PRESETS`.
pub fn parse_preset(value: Option<&JsonValue>) -> Result<Preset, OrganError> {
    match value {
        None => Ok(Preset::None),
        Some(JsonValue::Null) => Ok(Preset::None),
        Some(JsonValue::Str(s)) => match s.as_str() {
            "csv-excel-win" => Ok(Preset::Csv),
            "zip-names" => Ok(Preset::ZipNames),
            "utf16" => Ok(Preset::Utf16),
            _ => Err(invalid_preset(value.unwrap())),
        },
        Some(v) => Err(invalid_preset(v)),
    }
}

fn invalid_preset(v: &JsonValue) -> OrganError {
    OrganError::value_error(format!(
        "preset 非法：{}（允许 csv-excel-win / zip-names / utf16 / 省略）",
        super::pyrepr::py_repr_value(v)
    ))
}

pub struct Bom {
    pub present: bool,
    pub kind: &'static str,
    pub bytes_hex: String,
    pub byte_length: usize,
}

pub struct ConflictContent {
    pub body_hex: String,
    pub as_utf8: JsonValue,
    pub as_gb18030: JsonValue,
}

pub struct Utf16Info {
    pub byte_length: usize,
    pub unshifted_offset: usize,
    pub shifted_text: String,
}

pub struct ZipEntry {
    pub raw_name_hex: String,
    pub flag_bits: u32,
    pub flag_utf8: bool,
    pub interpretation: &'static str,
    pub name: Option<String>,
    pub alternatives: Vec<(&'static str, String)>,
    pub note: Option<&'static str>,
}

pub struct CsvInfo {
    pub delimiter: Option<&'static str>,
    pub counts: [usize; 4],
    pub candidates: Vec<(Codec, bool)>,
}

pub struct Sections {
    pub bom: Bom,
    pub bom_conflict: bool,
    pub content: Option<ConflictContent>,
    pub utf16: Option<Utf16Info>,
    pub zip_names: Option<Vec<ZipEntry>>,
    pub csv: Option<CsvInfo>,
}

/// `decode_attempt(data, codec)`.
pub fn decode_attempt(data: &[u8], codec: Codec) -> JsonValue {
    match codec::decode_string(codec, data) {
        Ok(text) => JsonValue::obj(vec![
            ("decodable", JsonValue::Bool(true)),
            ("text", JsonValue::str(text)),
        ]),
        Err(offset) => JsonValue::obj(vec![
            ("decodable", JsonValue::Bool(false)),
            ("byte_offset", JsonValue::Int(offset as i64)),
        ]),
    }
}

fn sniff_bom(data: &[u8]) -> Bom {
    for (kind, bom) in BOMS.iter() {
        if data.starts_with(bom) {
            return Bom {
                present: true,
                kind,
                bytes_hex: codec::hexdump(bom),
                byte_length: bom.len(),
            };
        }
    }
    Bom {
        present: false,
        kind: "",
        bytes_hex: String::new(),
        byte_length: 0,
    }
}

fn utf16_section(data: &[u8], bom_present: bool) -> Option<Utf16Info> {
    if bom_present {
        return None;
    }
    if data.starts_with(b"PK\x03\x04") {
        return None;
    }
    if data.len() % 2 == 0 || data.len() < 3 {
        return None;
    }
    for codec_id in [Codec::Utf16Le, Codec::Utf16Be] {
        let unshifted = match codec::decode_string(codec_id, data) {
            Ok(_) => continue,
            Err(off) => off,
        };
        match codec::decode_string(codec_id, &data[1..]) {
            Ok(shifted) => {
                return Some(Utf16Info {
                    byte_length: data.len(),
                    unshifted_offset: unshifted,
                    shifted_text: shifted,
                })
            }
            Err(_) => continue,
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&i| &haystack[i..i + needle.len()] == needle)
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut i = haystack.len() - needle.len();
    loop {
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn le_u16(data: &[u8], at: usize) -> u32 {
    data[at] as u32 | ((data[at + 1] as u32) << 8)
}

fn le_u32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// `probe.central_entries(data)`.
fn central_entries(data: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let len = data.len() as i64;
    let start: i64 = match rfind_bytes(data, b"PK\x05\x06") {
        Some(v) => v as i64,
        None => -1,
    };
    let mut count: Option<usize> = None;
    let mut offset: i64 = match find_bytes(data, b"PK\x01\x02") {
        Some(v) => v as i64,
        None => -1,
    };
    if start != -1 && len >= start + 20 {
        count = Some(le_u16(data, (start + 10) as usize) as usize);
        offset = le_u32(data, (start + 16) as usize) as i64;
    }

    let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut cursor = offset;
    while cursor >= 0
        && cursor + 46 <= len
        && &data[cursor as usize..cursor as usize + 4] == b"PK\x01\x02"
    {
        if let Some(c) = count {
            if entries.len() >= c {
                break;
            }
        }
        let flags = le_u16(data, (cursor + 8) as usize);
        let name_length = le_u16(data, (cursor + 28) as usize) as i64;
        let extra_length = le_u16(data, (cursor + 30) as usize) as i64;
        let comment_length = le_u16(data, (cursor + 32) as usize) as i64;
        let ns = (cursor + 46) as usize;
        let ne = ((cursor + 46 + name_length) as usize).min(data.len());
        let raw_name = if ns <= ne {
            data[ns..ne].to_vec()
        } else {
            Vec::new()
        };
        entries.push((flags, raw_name));
        cursor += 46 + name_length + extra_length + comment_length;
    }
    entries
}

fn zip_section(data: &[u8]) -> Option<Vec<ZipEntry>> {
    if data.get(..4) != Some(b"PK\x03\x04".as_slice()) {
        return None;
    }
    let mut names: Vec<ZipEntry> = Vec::new();
    for (flags, raw_name) in central_entries(data) {
        let flag_utf8 = flags & 0x0800 != 0;
        let utf8 = codec::decode_string(Codec::Utf8, &raw_name).ok();
        let cp437 = codec::decode_string(Codec::Cp437, &raw_name).ok();
        let interpretation = if flag_utf8 { "utf-8" } else { "cp437" };
        let (name, other_codec, other_name) = if flag_utf8 {
            (utf8.clone(), "cp437", cp437.clone())
        } else {
            (cp437.clone(), "utf-8", utf8.clone())
        };
        let mut alternatives: Vec<(&'static str, String)> = Vec::new();
        let mut note: Option<&'static str> = None;
        if let Some(other) = other_name {
            alternatives.push((other_codec, other));
            if !flag_utf8 {
                note = Some("two interpretations are listed; the tool does not choose");
            }
        }
        names.push(ZipEntry {
            raw_name_hex: codec::hexdump(&raw_name),
            flag_bits: flags,
            flag_utf8,
            interpretation,
            name,
            alternatives,
            note,
        });
    }
    Some(names)
}

fn csv_section(data: &[u8], preset: Preset) -> Option<CsvInfo> {
    if preset != Preset::Csv {
        return None;
    }
    let mut candidates: Vec<(Codec, bool)> = Vec::new();
    for codec_id in CSV_CODECS {
        let ok = codec::decode_string(codec_id, data).is_ok();
        candidates.push((codec_id, ok));
    }
    let sample = &data[..data.len().min(4096)];
    // latin-1 decoding is 1:1 with bytes; `splitlines()[0]` is the prefix before
    // the first line break.
    let mut end = sample.len();
    for (i, &b) in sample.iter().enumerate() {
        if matches!(b, 0x0A | 0x0B | 0x0C | 0x0D | 0x1C | 0x1D | 0x1E | 0x85) {
            end = i;
            break;
        }
    }
    let first_line = &sample[..end];
    let mut counts = [0usize; 4];
    for (k, delim) in CSV_DELIMITERS.iter().enumerate() {
        let d = delim.as_bytes()[0];
        counts[k] = first_line.iter().filter(|&&b| b == d).count();
    }
    let mut delimiter: Option<&'static str> = None;
    let mut best_count = 0usize;
    for (k, delim) in CSV_DELIMITERS.iter().enumerate() {
        if counts[k] > best_count {
            delimiter = Some(delim);
            best_count = counts[k];
        }
    }
    Some(CsvInfo {
        delimiter,
        counts,
        candidates,
    })
}

/// `probe.inspect_bytes(data, preset)`.
pub fn inspect_bytes(data: &[u8], preset: Preset) -> Sections {
    let mut sections = Sections {
        bom: Bom {
            present: false,
            kind: "",
            bytes_hex: String::new(),
            byte_length: 0,
        },
        bom_conflict: false,
        content: None,
        utf16: None,
        zip_names: None,
        csv: None,
    };

    if preset != Preset::ZipNames {
        let bom = sniff_bom(data);
        let mut conflict = false;
        let mut content: Option<ConflictContent> = None;
        if bom.present {
            let body = &data[bom.byte_length..];
            let declared = codec::decode_string(Codec::from_name(bom.kind).unwrap(), body);
            if declared.is_err() {
                conflict = true;
                content = Some(ConflictContent {
                    body_hex: codec::hexdump(body),
                    as_utf8: decode_attempt(body, Codec::Utf8),
                    as_gb18030: decode_attempt(body, Codec::Gb18030),
                });
            }
        }
        sections.bom = bom;
        sections.bom_conflict = conflict;
        sections.content = content;
    }

    let bom_present = sections.bom.present;
    if matches!(preset, Preset::None | Preset::Utf16) {
        if let Some(info) = utf16_section(data, bom_present) {
            sections.utf16 = Some(info);
        }
    }
    if matches!(preset, Preset::None | Preset::ZipNames) {
        if let Some(names) = zip_section(data) {
            sections.zip_names = Some(names);
        }
    }
    if matches!(preset, Preset::None | Preset::Csv) {
        if let Some(csv) = csv_section(data, preset) {
            sections.csv = Some(csv);
        }
    }
    sections
}
