//! Minimal read-only ZIP container reader (mirrors what `python-zipfile` exposes
//! to `pack/reader.py`: per-entry container facts plus the member bytes).

use flate2::read::DeflateDecoder;
use std::io::Read;

/// Python exception name + message of a container read failure.
#[derive(Debug, Clone)]
pub struct ZipError {
    pub name: &'static str,
    pub message: String,
}

impl ZipError {
    fn bad(message: impl Into<String>) -> ZipError {
        ZipError {
            name: "BadZipFile",
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub compress_type: u16,
    pub flag_bits: u16,
    pub crc32: u32,
    pub compress_size: u64,
    pub file_size: u64,
    pub external_attr: u32,
    pub create_system: u8,
    pub date_time: (u16, u16, u16, u16, u16, u16),
    pub header_offset: u64,
}

pub struct ZipArchive {
    pub entries: Vec<ZipEntry>,
    data: Vec<u8>,
}

const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

fn decode_name(raw: &[u8], flags: u16) -> String {
    if flags & 0x800 != 0 {
        match std::str::from_utf8(raw) {
            Ok(s) => s.to_string(),
            Err(_) => String::from_utf8_lossy(raw).to_string(),
        }
    } else {
        raw.iter()
            .map(|b| {
                if *b < 0x80 {
                    *b as char
                } else {
                    CP437[(*b - 0x80) as usize]
                }
            })
            .collect()
    }
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_at(data: &[u8], off: usize) -> Option<u64> {
    let slice = data.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn dos_time(date: u16, time: u16) -> (u16, u16, u16, u16, u16, u16) {
    let year = 1980 + ((date >> 9) & 0x7F);
    let month = (date >> 5) & 0x0F;
    let day = date & 0x1F;
    let hour = (time >> 11) & 0x1F;
    let minute = (time >> 5) & 0x3F;
    let second = (time & 0x1F) * 2;
    (year, month, day, hour, minute, second)
}

impl ZipArchive {
    /// \`zipfile.ZipFile(path, "r")\` (metadata only; local headers are read lazily).
    pub fn open(path: &str) -> Result<ZipArchive, ZipError> {
        let data = std::fs::read(path).map_err(|e| ZipError {
            name: "OSError",
            message: format!("[Errno {}] {}", e.raw_os_error().unwrap_or(0), e),
        })?;
        ZipArchive::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<ZipArchive, ZipError> {
        let len = data.len();
        if len < 22 {
            return Err(ZipError::bad("File is not a zip file"));
        }
        // Locate the end-of-central-directory record the way CPython does.
        let max_comment_start = len.saturating_sub(65535 + 22);
        let sig = [0x50u8, 0x4bu8, 0x05u8, 0x06u8];
        let mut eocd: Option<usize> = None;
        let mut search_end = len;
        while search_end >= 22 {
            let found = data[..search_end]
                .windows(4)
                .rposition(|w| w == sig)
                .filter(|pos| *pos >= max_comment_start);
            let pos = match found {
                Some(p) => p,
                None => break,
            };
            if pos + 22 <= len {
                let comment_len = u16_at(&data, pos + 20).unwrap_or(0) as usize;
                if pos + 22 + comment_len == len {
                    eocd = Some(pos);
                    break;
                }
            }
            search_end = pos;
            if search_end < 22 {
                break;
            }
        }
        let eocd = match eocd {
            Some(p) => p,
            None => return Err(ZipError::bad("File is not a zip file")),
        };
        let mut total_entries = u16_at(&data, eocd + 10).unwrap_or(0) as u64;
        let mut cd_size = u32_at(&data, eocd + 12).unwrap_or(0) as u64;
        let mut cd_offset = u32_at(&data, eocd + 16).unwrap_or(0) as u64;
        if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
            if let Some(locator_pos) = eocd.checked_sub(20) {
                if u32_at(&data, locator_pos) == Some(0x0706_4b50) {
                    let z64 = u64_at(&data, locator_pos + 8).unwrap_or(0) as usize;
                    if u32_at(&data, z64) == Some(0x0606_4b50) {
                        total_entries = u64_at(&data, z64 + 32).unwrap_or(total_entries);
                        cd_size = u64_at(&data, z64 + 40).unwrap_or(cd_size);
                        cd_offset = u64_at(&data, z64 + 48).unwrap_or(cd_offset);
                    }
                }
            }
        }
        let _ = cd_size;
        let mut entries = Vec::with_capacity(total_entries as usize);
        let mut cursor = cd_offset as usize;
        for _ in 0..total_entries {
            if u32_at(&data, cursor) != Some(0x0201_4b50) {
                return Err(ZipError::bad("Bad magic number for central directory"));
            }
            let made_by = u16_at(&data, cursor + 4).unwrap_or(0);
            let flags = u16_at(&data, cursor + 8).unwrap_or(0);
            let method = u16_at(&data, cursor + 10).unwrap_or(0);
            let mtime = u16_at(&data, cursor + 12).unwrap_or(0);
            let mdate = u16_at(&data, cursor + 14).unwrap_or(0);
            let crc = u32_at(&data, cursor + 16).unwrap_or(0);
            let csize = u32_at(&data, cursor + 20).unwrap_or(0) as u64;
            let usize32 = u32_at(&data, cursor + 24).unwrap_or(0) as u64;
            let name_len = u16_at(&data, cursor + 28).unwrap_or(0) as usize;
            let extra_len = u16_at(&data, cursor + 30).unwrap_or(0) as usize;
            let comment_len = u16_at(&data, cursor + 32).unwrap_or(0) as usize;
            let external_attr = u32_at(&data, cursor + 38).unwrap_or(0);
            let mut header_offset = u32_at(&data, cursor + 42).unwrap_or(0) as u64;
            let name_start = cursor + 46;
            let name_end = name_start + name_len;
            let raw_name = data
                .get(name_start..name_end)
                .ok_or_else(|| ZipError::bad("File is not a zip file"))?;
            let name = decode_name(raw_name, flags);
            let extra_end = name_end + extra_len;
            let extra = data
                .get(name_end..extra_end)
                .ok_or_else(|| ZipError::bad("File is not a zip file"))?;
            // zip64 extended information extra field
            let mut file_size = usize32;
            let mut compress_size = csize;
            let mut epos = 0usize;
            while epos + 4 <= extra.len() {
                let header_id = u16_at(extra, epos).unwrap_or(0);
                let block_len = u16_at(extra, epos + 2).unwrap_or(0) as usize;
                let body = extra.get(epos + 4..epos + 4 + block_len);
                if header_id == 0x0001 {
                    if let Some(body) = body {
                        let mut bp = 0usize;
                        if usize32 == 0xFFFF_FFFF {
                            if let Some(v) = u64_at(body, bp) {
                                file_size = v;
                            }
                            bp += 8;
                        }
                        if csize == 0xFFFF_FFFF {
                            if let Some(v) = u64_at(body, bp) {
                                compress_size = v;
                            }
                            bp += 8;
                        }
                        if header_offset == 0xFFFF_FFFF {
                            if let Some(v) = u64_at(body, bp) {
                                header_offset = v;
                            }
                        }
                    }
                }
                epos += 4 + block_len;
            }
            entries.push(ZipEntry {
                name,
                compress_type: method,
                flag_bits: flags,
                crc32: crc,
                compress_size,
                file_size,
                external_attr,
                create_system: (made_by >> 8) as u8,
                date_time: dos_time(mdate, mtime),
                header_offset,
            });
            cursor = extra_end + comment_len;
        }
        Ok(ZipArchive { entries, data })
    }

    /// Member bytes (stored / raw deflate), with the same checks CPython applies.
    pub fn read_member(&self, index: usize) -> Result<Vec<u8>, ZipError> {
        let entry = &self.entries[index];
        let header = entry.header_offset as usize;
        if u32_at(&self.data, header) != Some(0x0403_4b50) {
            return Err(ZipError::bad("Bad magic number for file header"));
        }
        let name_len = u16_at(&self.data, header + 26).unwrap_or(0) as usize;
        let extra_len = u16_at(&self.data, header + 28).unwrap_or(0) as usize;
        let data_start = header + 30 + name_len + extra_len;
        let data_end = data_start + entry.compress_size as usize;
        let raw = self
            .data
            .get(data_start..data_end)
            .ok_or_else(|| ZipError::bad("Truncated file header"))?;
        let bytes: Vec<u8> = match entry.compress_type {
            0 => raw.to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(raw);
                let mut out = Vec::new();
                decoder.read_to_end(&mut out).map_err(|e| ZipError {
                    name: "zlib.error",
                    message: format!("Error while decompressing: {}", e),
                })?;
                out
            }
            12 | 14 => {
                return Err(ZipError {
                    name: "NotImplementedError",
                    message: "That compression method is not supported".to_string(),
                })
            }
            other => {
                return Err(ZipError {
                    name: "NotImplementedError",
                    message: format!("That compression method is not supported ({})", other),
                })
            }
        };
        let mut crc = Crc32::new();
        crc.update(&bytes);
        if crc.sum() != entry.crc32 {
            return Err(ZipError::bad(format!(
                "Bad CRC-32 for file {}",
                organ_core::json::py_repr_str(&entry.name)
            )));
        }
        Ok(bytes)
    }
}

/// IEEE CRC-32 (what \`zipfile\` checks on read).
pub struct Crc32 {
    value: u32,
}

impl Crc32 {
    pub fn new() -> Crc32 {
        Crc32 { value: 0xFFFF_FFFF }
    }
    pub fn update(&mut self, data: &[u8]) {
        for byte in data {
            let mut crc = self.value ^ (*byte as u32);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
            self.value = crc;
        }
    }
    pub fn sum(&self) -> u32 {
        self.value ^ 0xFFFF_FFFF
    }
}
