//! Codec tables and encode/decode that reproduce CPython's codecs byte for byte.
//!
//! The tables in `tables.bin` were generated from the legacy Python oracle
//! (CPython codecs) and are embedded verbatim; no codec table is synthesised at
//! run time.  Layout (little-endian u32):
//!
//! ```text
//!   offset 0       dec1  : 8 * 256      (gb18030, gbk, big5, shift_jis, euc-jp, euc-kr, cp1252, cp437)
//!   offset 2048    dec2  : 6 * 65536    (same first six; key = b1 << 8 | b2; INVALID = 0xFFFFFFFF)
//!   offset 395264  dec3  : 65536        (euc-jp 0x8F b2 b3; key = b2 << 8 | b3)
//!   offset 460800  enc   : 8 * 65536    (encoded bytes of one code point: len << 24 | bytes,
//!                                         0 = not encodable, 0xFF000000 | idx = euc-kr 8-byte pool)
//!   offset 985088  ranges: count + 3 * count  (gb18030 4-byte: linear_start, linear_end, cp_start)
//!   offset 985710  kr    : count + 2 * count  (euc-kr 8-byte encodings as two big-endian u32)
//! ```
//!
//! Zero initialisation cost: every table is read straight out of the embedded
//! blob; nothing is copied or parsed at startup.  All table reads are unchecked
//! (offsets are compile-time constants inside the blob, guarded by debug
//! assertions), and callers reserve output capacity up front so the inner loops
//! only do pointer writes.

static BLOB: &[u8] = include_bytes!("tables.bin");

const DEC1_BASE: usize = 0;
const DEC2_BASE: usize = 2048;
const DEC3_EUCJP_BASE: usize = 395264;
const ENC_BASE: usize = 460800;
const RANGES_BASE: usize = 985088;
const KRMULTI_BASE: usize = 985710;

const INVALID: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Codec {
    Utf8 = 0,
    Gb18030 = 1,
    Gbk = 2,
    Big5 = 3,
    ShiftJis = 4,
    EucJp = 5,
    EucKr = 6,
    Cp1252 = 7,
    Latin1 = 8,
    Cp437 = 9,
    Utf16Le = 10,
    Utf16Be = 11,
    Utf32Le = 12,
    Utf32Be = 13,
}

/// Frozen encoder set (`spec.ENCODERS`).
pub const DEFAULT_ENCODERS: [Codec; 10] = [
    Codec::Utf8,
    Codec::Gb18030,
    Codec::Gbk,
    Codec::Big5,
    Codec::ShiftJis,
    Codec::EucJp,
    Codec::EucKr,
    Codec::Cp1252,
    Codec::Latin1,
    Codec::Cp437,
];

/// Frozen decoder set (`spec.DECODERS`).
pub const DEFAULT_DECODERS: [Codec; 7] = [
    Codec::Utf8,
    Codec::Gb18030,
    Codec::Big5,
    Codec::ShiftJis,
    Codec::EucKr,
    Codec::Cp1252,
    Codec::Latin1,
];

const NAMES: [&str; 14] = [
    "utf-8",
    "gb18030",
    "gbk",
    "big5",
    "shift_jis",
    "euc-jp",
    "euc-kr",
    "cp1252",
    "latin-1",
    "cp437",
    "utf-16-le",
    "utf-16-be",
    "utf-32-le",
    "utf-32-be",
];

impl Codec {
    #[inline]
    pub fn name(self) -> &'static str {
        NAMES[self as usize]
    }

    pub fn from_name(name: &str) -> Option<Codec> {
        match name {
            "utf-8" => Some(Codec::Utf8),
            "gb18030" => Some(Codec::Gb18030),
            "gbk" => Some(Codec::Gbk),
            "big5" => Some(Codec::Big5),
            "shift_jis" => Some(Codec::ShiftJis),
            "euc-jp" => Some(Codec::EucJp),
            "euc-kr" => Some(Codec::EucKr),
            "cp1252" => Some(Codec::Cp1252),
            "latin-1" => Some(Codec::Latin1),
            "cp437" => Some(Codec::Cp437),
            "utf-16-le" => Some(Codec::Utf16Le),
            "utf-16-be" => Some(Codec::Utf16Be),
            "utf-32-le" => Some(Codec::Utf32Le),
            "utf-32-be" => Some(Codec::Utf32Be),
            _ => None,
        }
    }

    #[inline]
    pub fn from_u8(v: u8) -> Codec {
        match v {
            0 => Codec::Utf8,
            1 => Codec::Gb18030,
            2 => Codec::Gbk,
            3 => Codec::Big5,
            4 => Codec::ShiftJis,
            5 => Codec::EucJp,
            6 => Codec::EucKr,
            7 => Codec::Cp1252,
            8 => Codec::Latin1,
            9 => Codec::Cp437,
            10 => Codec::Utf16Le,
            11 => Codec::Utf16Be,
            12 => Codec::Utf32Le,
            _ => Codec::Utf32Be,
        }
    }
}

/// `enc` / `dec1` / `dec2` table slot: generator order
/// (gb18030, gbk, big5, shift_jis, euc-jp, euc-kr, cp1252, cp437 -> 0..8).
#[inline(always)]
fn slot(codec: Codec) -> usize {
    match codec {
        Codec::Gb18030 => 0,
        Codec::Gbk => 1,
        Codec::Big5 => 2,
        Codec::ShiftJis => 3,
        Codec::EucJp => 4,
        Codec::EucKr => 5,
        Codec::Cp1252 => 6,
        Codec::Cp437 => 7,
        _ => 0,
    }
}

#[inline(always)]
fn u32_at(idx: usize) -> u32 {
    debug_assert!(idx < BLOB.len() / 4);
    unsafe {
        let p = BLOB.as_ptr().add(idx * 4);
        u32::from_le_bytes([*p, *p.add(1), *p.add(2), *p.add(3)])
    }
}

/// Append the UTF-8 encoding of `cp`; the caller must have reserved 4 bytes.
#[inline(always)]
fn push_cp(cp: u32, out: &mut Vec<u8>) {
    unsafe {
        let len = out.len();
        let p = out.as_mut_ptr().add(len);
        if cp < 0x80 {
            *p = cp as u8;
            out.set_len(len + 1);
        } else if cp < 0x800 {
            *p = 0xC0 | (cp >> 6) as u8;
            *p.add(1) = 0x80 | (cp & 0x3F) as u8;
            out.set_len(len + 2);
        } else if cp < 0x10000 {
            *p = 0xE0 | (cp >> 12) as u8;
            *p.add(1) = 0x80 | ((cp >> 6) & 0x3F) as u8;
            *p.add(2) = 0x80 | (cp & 0x3F) as u8;
            out.set_len(len + 3);
        } else {
            *p = 0xF0 | (cp >> 18) as u8;
            *p.add(1) = 0x80 | ((cp >> 12) & 0x3F) as u8;
            *p.add(2) = 0x80 | ((cp >> 6) & 0x3F) as u8;
            *p.add(3) = 0x80 | (cp & 0x3F) as u8;
            out.set_len(len + 4);
        }
    }
}

/// Append `len` (1..=4) big-endian bytes of the packed encode-table entry.
#[inline(always)]
fn push_packed(v: u32, out: &mut Vec<u8>) {
    let len = (v >> 24) as usize;
    unsafe {
        let base = out.len();
        let p = out.as_mut_ptr().add(base);
        match len {
            1 => {
                *p = v as u8;
            }
            2 => {
                *p = (v >> 8) as u8;
                *p.add(1) = v as u8;
            }
            3 => {
                *p = (v >> 16) as u8;
                *p.add(1) = (v >> 8) as u8;
                *p.add(2) = v as u8;
            }
            4 => {
                *p = (v >> 24) as u8;
                *p.add(1) = (v >> 16) as u8;
                *p.add(2) = (v >> 8) as u8;
                *p.add(3) = v as u8;
            }
            _ => {}
        }
        out.set_len(base + len);
    }
}

// ------------------------------------------------------------------ gb18030 4-byte ranges

fn range_count() -> usize {
    u32_at(RANGES_BASE) as usize
}

#[inline(always)]
fn range_at(k: usize) -> (u32, u32, u32) {
    let base = RANGES_BASE + 1 + 3 * k;
    (u32_at(base), u32_at(base + 1), u32_at(base + 2))
}

/// linear index -> code point (gb18030 4-byte).
fn range_fwd(lin: u32) -> Option<u32> {
    let count = range_count();
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if range_at(mid).0 <= lin {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let (a, b, c) = range_at(lo - 1);
    if lin <= b {
        Some(c + (lin - a))
    } else {
        None
    }
}

/// code point -> linear index (gb18030 4-byte).
fn range_rev(cp: u32) -> Option<u32> {
    let count = range_count();
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if range_at(mid).2 <= cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let (a, b, c) = range_at(lo - 1);
    if cp <= c + (b - a) {
        Some(a + (cp - c))
    } else {
        None
    }
}

#[inline(always)]
fn push_gb4(lin: u32, out: &mut Vec<u8>) {
    unsafe {
        let base = out.len();
        let p = out.as_mut_ptr().add(base);
        *p = (0x81 + lin / 12600) as u8;
        *p.add(1) = (0x30 + (lin / 1260) % 10) as u8;
        *p.add(2) = (0x81 + (lin / 10) % 126) as u8;
        *p.add(3) = (0x30 + lin % 10) as u8;
        out.set_len(base + 4);
    }
}

// ------------------------------------------------------------------ encode

/// Encode `s` with `codec` into `out`; `Err(char_offset)` mirrors
/// `UnicodeEncodeError.start`.  Output bytes are appended.
#[inline]
pub fn encode(codec: Codec, s: &str, out: &mut Vec<u8>) -> Result<(), usize> {
    out.reserve(s.len() * 4 + 8);
    match codec {
        Codec::Utf8 => {
            out.extend_from_slice(s.as_bytes());
            Ok(())
        }
        Codec::Latin1 => {
            for (i, ch) in s.chars().enumerate() {
                let cp = ch as u32;
                if cp > 0xFF {
                    return Err(i);
                }
                out.push(cp as u8);
            }
            Ok(())
        }
        Codec::Gb18030 => {
            let base = ENC_BASE + slot(codec) * 65536;
            for (i, ch) in s.chars().enumerate() {
                let cp = ch as u32;
                if cp < 0x80 {
                    out.push(cp as u8);
                    continue;
                }
                if cp < 0x10000 {
                    let v = u32_at(base + cp as usize);
                    if v != 0 {
                        push_packed(v, out);
                        continue;
                    }
                }
                match range_rev(cp) {
                    Some(lin) => push_gb4(lin, out),
                    None => return Err(i),
                }
            }
            Ok(())
        }
        Codec::Utf16Le | Codec::Utf16Be | Codec::Utf32Le | Codec::Utf32Be => Err(0),
        _ => {
            let base = ENC_BASE + slot(codec) * 65536;
            for (i, ch) in s.chars().enumerate() {
                let cp = ch as u32;
                if cp < 0x80 {
                    out.push(cp as u8);
                    continue;
                }
                if cp >= 0x10000 {
                    return Err(i);
                }
                let v = u32_at(base + cp as usize);
                if v == 0 {
                    return Err(i);
                }
                if (v >> 24) == 0xFF {
                    let idx = (v & 0x00FF_FFFF) as usize;
                    let mbase = KRMULTI_BASE + 1 + 2 * idx;
                    let hi = u32_at(mbase);
                    let lo = u32_at(mbase + 1);
                    out.extend_from_slice(&hi.to_be_bytes());
                    out.extend_from_slice(&lo.to_be_bytes());
                } else {
                    push_packed(v, out);
                }
            }
            Ok(())
        }
    }
}

// ------------------------------------------------------------------ decode

/// Decode `data` with `codec`, appending UTF-8 bytes to `out`;
/// `Err(byte_offset)` mirrors `UnicodeDecodeError.start`.
#[inline]
pub fn decode(codec: Codec, data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    out.reserve(data.len() * 3 + 8);
    match codec {
        Codec::Utf8 => decode_utf8(data, out),
        Codec::Latin1 => {
            for &b in data {
                push_cp(b as u32, out);
            }
            Ok(())
        }
        Codec::Cp1252 | Codec::Cp437 => decode_single(codec, data, out),
        Codec::ShiftJis => decode_shift_jis(data, out),
        Codec::Gbk | Codec::Big5 => decode_two_byte(codec, data, out),
        Codec::Gb18030 => decode_gb18030(data, out),
        Codec::EucKr => decode_euc_kr(data, out),
        Codec::EucJp => decode_euc_jp(data, out),
        Codec::Utf16Le => decode_utf16(data, true, out),
        Codec::Utf16Be => decode_utf16(data, false, out),
        Codec::Utf32Le => decode_utf32(data, true, out),
        Codec::Utf32Be => decode_utf32(data, false, out),
    }
}

/// Convenience: decode into a fresh `String`.
pub fn decode_string(codec: Codec, data: &[u8]) -> Result<String, usize> {
    let mut buf: Vec<u8> = Vec::with_capacity(data.len() * 3 + 8);
    decode(codec, data, &mut buf)?;
    Ok(String::from_utf8(buf).expect("codec output is valid utf-8"))
}

#[inline]
fn decode_utf8(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        let (need, lo, hi): (usize, u8, u8) = match b {
            0xC2..=0xDF => (1, 0x80, 0xBF),
            0xE0 => (2, 0xA0, 0xBF),
            0xE1..=0xEC | 0xEE..=0xEF => (2, 0x80, 0xBF),
            0xED => (2, 0x80, 0x9F),
            0xF0 => (3, 0x90, 0xBF),
            0xF1..=0xF3 => (3, 0x80, 0xBF),
            0xF4 => (3, 0x80, 0x8F),
            _ => return Err(i),
        };
        if i + need >= n {
            return Err(i);
        }
        let b1 = data[i + 1];
        if b1 < lo || b1 > hi {
            return Err(i);
        }
        let mut k = 2usize;
        while k <= need {
            let c = data[i + k];
            if !(0x80..=0xBF).contains(&c) {
                return Err(i);
            }
            k += 1;
        }
        i += need + 1;
    }
    out.extend_from_slice(data);
    Ok(())
}

#[inline]
fn decode_single(codec: Codec, data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let base = DEC1_BASE + slot(codec) * 256;
    for (i, &b) in data.iter().enumerate() {
        let v = u32_at(base + b as usize);
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
    }
    Ok(())
}

#[inline]
fn decode_two_byte(codec: Codec, data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(codec) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let v = u32_at(t + (((b as usize) << 8) | data[i + 1] as usize));
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

#[inline]
fn decode_shift_jis(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::ShiftJis) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if (0xA1..=0xDF).contains(&b) {
            push_cp(0xFF61 + (b as u32 - 0xA1), out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let v = u32_at(t + (((b as usize) << 8) | data[i + 1] as usize));
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

#[inline]
fn decode_gb18030(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::Gb18030) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let b2 = data[i + 1];
        if (0x30..=0x39).contains(&b2) {
            if i + 3 >= n {
                return Err(i);
            }
            let b3 = data[i + 2];
            let b4 = data[i + 3];
            if !(0x81..=0xFE).contains(&b3) || !(0x30..=0x39).contains(&b4) {
                return Err(i);
            }
            let lin = ((b as u32 - 0x81) * 10 + (b2 as u32 - 0x30)) * 1260
                + (b3 as u32 - 0x81) * 10
                + (b4 as u32 - 0x30);
            match range_fwd(lin) {
                Some(cp) => push_cp(cp, out),
                None => return Err(i),
            }
            i += 4;
            continue;
        }
        let v = u32_at(t + (((b as usize) << 8) | b2 as usize));
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

const KR_LEAD: u16 = 0xA4D4;

fn jamo_lookup(table: &[(u16, u32)], key: u16) -> Option<u32> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// EUC-KR (CP949/UHC) hangul jamo tables used by CPython's syllable composition.
const KR_L: [(u16, u32); 19] = [
    (0xA4A1, 0),
    (0xA4A2, 1),
    (0xA4A4, 2),
    (0xA4A7, 3),
    (0xA4A8, 4),
    (0xA4A9, 5),
    (0xA4B1, 6),
    (0xA4B2, 7),
    (0xA4B3, 8),
    (0xA4B5, 9),
    (0xA4B6, 10),
    (0xA4B7, 11),
    (0xA4B8, 12),
    (0xA4B9, 13),
    (0xA4BA, 14),
    (0xA4BB, 15),
    (0xA4BC, 16),
    (0xA4BD, 17),
    (0xA4BE, 18),
];
const KR_V: [(u16, u32); 21] = [
    (0xA4BF, 0),
    (0xA4C0, 1),
    (0xA4C1, 2),
    (0xA4C2, 3),
    (0xA4C3, 4),
    (0xA4C4, 5),
    (0xA4C5, 6),
    (0xA4C6, 7),
    (0xA4C7, 8),
    (0xA4C8, 9),
    (0xA4C9, 10),
    (0xA4CA, 11),
    (0xA4CB, 12),
    (0xA4CC, 13),
    (0xA4CD, 14),
    (0xA4CE, 15),
    (0xA4CF, 16),
    (0xA4D0, 17),
    (0xA4D1, 18),
    (0xA4D2, 19),
    (0xA4D3, 20),
];
const KR_T: [(u16, u32); 28] = [
    (0xA4D4, 0),
    (0xA4A1, 1),
    (0xA4A2, 2),
    (0xA4A3, 3),
    (0xA4A4, 4),
    (0xA4A5, 5),
    (0xA4A6, 6),
    (0xA4A7, 7),
    (0xA4A9, 8),
    (0xA4AA, 9),
    (0xA4AB, 10),
    (0xA4AC, 11),
    (0xA4AD, 12),
    (0xA4AE, 13),
    (0xA4AF, 14),
    (0xA4B0, 15),
    (0xA4B1, 16),
    (0xA4B2, 17),
    (0xA4B4, 18),
    (0xA4B5, 19),
    (0xA4B6, 20),
    (0xA4B7, 21),
    (0xA4B8, 22),
    (0xA4BA, 23),
    (0xA4BB, 24),
    (0xA4BC, 25),
    (0xA4BD, 26),
    (0xA4BE, 27),
];

#[inline]
fn decode_euc_kr(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::EucKr) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let b2 = data[i + 1];
        if (((b as u16) << 8) | b2 as u16) == KR_LEAD {
            if i + 7 >= n {
                return Err(i);
            }
            let key = |p: usize| -> u16 { ((data[p] as u16) << 8) | data[p + 1] as u16 };
            let l = jamo_lookup(&KR_L, key(i + 2));
            let v = jamo_lookup(&KR_V, key(i + 4));
            let t3 = jamo_lookup(&KR_T, key(i + 6));
            match (l, v, t3) {
                (Some(l), Some(v), Some(t3)) => {
                    push_cp(0xAC00 + l * 588 + v * 28 + t3, out);
                    i += 8;
                    continue;
                }
                _ => return Err(i),
            }
        }
        let v = u32_at(t + (((b as usize) << 8) | b2 as usize));
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

#[inline]
fn decode_euc_jp(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::EucJp) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let b2 = data[i + 1];
        if b == 0x8E {
            if (0xA1..=0xDF).contains(&b2) {
                push_cp(0xFF61 + (b2 as u32 - 0xA1), out);
                i += 2;
                continue;
            }
            return Err(i);
        }
        if b == 0x8F {
            if i + 2 >= n {
                return Err(i);
            }
            let v = u32_at(DEC3_EUCJP_BASE + (((b2 as usize) << 8) | data[i + 2] as usize));
            if v == INVALID {
                return Err(i);
            }
            push_cp(v, out);
            i += 3;
            continue;
        }
        let v = u32_at(t + (((b as usize) << 8) | b2 as usize));
        if v == INVALID {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

#[inline]
fn decode_utf16(data: &[u8], le: bool, out: &mut Vec<u8>) -> Result<(), usize> {
    let n = data.len();
    let mut i = 0usize;
    let unit = |p: usize| -> u32 {
        if le {
            data[p] as u32 | ((data[p + 1] as u32) << 8)
        } else {
            ((data[p] as u32) << 8) | data[p + 1] as u32
        }
    };
    while i + 1 < n {
        let u = unit(i);
        if (0xD800..=0xDBFF).contains(&u) {
            if i + 3 >= n {
                return Err(i);
            }
            let u2 = unit(i + 2);
            if !(0xDC00..=0xDFFF).contains(&u2) {
                return Err(i);
            }
            push_cp(0x10000 + ((u - 0xD800) << 10) + (u2 - 0xDC00), out);
            i += 4;
        } else if (0xDC00..=0xDFFF).contains(&u) {
            return Err(i);
        } else {
            push_cp(u, out);
            i += 2;
        }
    }
    if i < n {
        return Err(i);
    }
    Ok(())
}

#[inline]
fn decode_utf32(data: &[u8], le: bool, out: &mut Vec<u8>) -> Result<(), usize> {
    let n = data.len();
    let mut i = 0usize;
    while i + 3 < n {
        let cp = if le {
            u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
        } else {
            u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
        };
        if cp > 0x10FFFF || (0xD800..=0xDFFF).contains(&cp) {
            return Err(i);
        }
        push_cp(cp, out);
        i += 4;
    }
    if i < n {
        return Err(i);
    }
    Ok(())
}

/// Upper-case hex, one space between bytes (`chain.hexdump`).
pub fn hexdump(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if data.is_empty() {
        return String::new();
    }
    let mut s = String::with_capacity(data.len() * 3 - 1);
    for (i, &b) in data.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

// ------------------------------------------------------------------ canonical probes

/// True when `decode(encode(s, codec), codec) == s` holds for every text `s`
/// that encodes successfully.  Two CPython quirks break it: `shift_jis` and
/// `euc-jp` map U+00A5 / U+203E onto the ASCII bytes 0x5C / 0x7E (which decode
/// back as `\\` / `~`), and `euc-kr` maps U+3164 onto 0xA4D4 (which the decoder
/// reads as a hangul-composition lead).  Every other encoder round-trips.
pub fn encode_roundtrips(codec: Codec, s: &str) -> bool {
    match codec {
        Codec::ShiftJis | Codec::EucJp => {
            !s.chars().any(|c| c == '\u{A5}' || c == '\u{203E}')
        }
        Codec::EucKr => !s.chars().any(|c| c == '\u{3164}'),
        _ => true,
    }
}

/// Decode and require every consumed sequence to re-encode to the same bytes
/// (`encode(codec, decode(codec, data)) == data`).  This folds
/// `verify_lossless`'s inverse probe into the decode pass: canonical codecs
/// (utf-8, latin-1, cp1252, cp437) are bijections, and the CJK decoders check
/// the encode table entry of each decoded character in one lookup.
pub fn decode_checked(codec: Codec, data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    match codec {
        Codec::Gb18030 => {
            out.reserve(data.len() * 3 + 8);
            decode_gb18030_checked(data, out)
        }
        Codec::Big5 => {
            out.reserve(data.len() * 3 + 8);
            decode_two_byte_checked(Codec::Big5, data, out)
        }
        Codec::ShiftJis => {
            out.reserve(data.len() * 3 + 8);
            decode_shift_jis_checked(data, out)
        }
        Codec::EucKr => {
            out.reserve(data.len() * 3 + 8);
            decode_euc_kr_checked(data, out)
        }
        other => decode(other, data, out),
    }
}

#[inline(always)]
fn pair_is_canonical(enc_table: usize, cp: u32, key: usize) -> bool {
    cp < 0x10000 && u32_at(enc_table + cp as usize) == ((2u32 << 24) | key as u32)
}

fn decode_two_byte_checked(codec: Codec, data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(codec) * 65536;
    let e = ENC_BASE + slot(codec) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let key = ((b as usize) << 8) | data[i + 1] as usize;
        let v = u32_at(t + key);
        if v == INVALID || !pair_is_canonical(e, v, key) {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

fn decode_shift_jis_checked(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::ShiftJis) * 65536;
    let e = ENC_BASE + slot(Codec::ShiftJis) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if (0xA1..=0xDF).contains(&b) {
            // halfwidth katakana: 0xA1..0xDF round-trips through its own byte
            push_cp(0xFF61 + (b as u32 - 0xA1), out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let key = ((b as usize) << 8) | data[i + 1] as usize;
        let v = u32_at(t + key);
        if v == INVALID || !pair_is_canonical(e, v, key) {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

fn decode_gb18030_checked(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::Gb18030) * 65536;
    let e = ENC_BASE + slot(Codec::Gb18030) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let b2 = data[i + 1];
        if (0x30..=0x39).contains(&b2) {
            if i + 3 >= n {
                return Err(i);
            }
            let b3 = data[i + 2];
            let b4 = data[i + 3];
            if !(0x81..=0xFE).contains(&b3) || !(0x30..=0x39).contains(&b4) {
                return Err(i);
            }
            let lin = ((b as u32 - 0x81) * 10 + (b2 as u32 - 0x30)) * 1260
                + (b3 as u32 - 0x81) * 10
                + (b4 as u32 - 0x30);
            // 4-byte sequences are canonical by construction: the ranges are a
            // bijection between linear slots and code points outside the 2-byte set.
            match range_fwd(lin) {
                Some(cp) => push_cp(cp, out),
                None => return Err(i),
            }
            i += 4;
            continue;
        }
        let key = ((b as usize) << 8) | b2 as usize;
        let v = u32_at(t + key);
        if v == INVALID || !pair_is_canonical(e, v, key) {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

fn decode_euc_kr_checked(data: &[u8], out: &mut Vec<u8>) -> Result<(), usize> {
    let t = DEC2_BASE + slot(Codec::EucKr) * 65536;
    let e = ENC_BASE + slot(Codec::EucKr) * 65536;
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if b < 0x80 {
            push_cp(b as u32, out);
            i += 1;
            continue;
        }
        if i + 1 >= n {
            return Err(i);
        }
        let b2 = data[i + 1];
        if (((b as u16) << 8) | b2 as u16) == KR_LEAD {
            if i + 7 >= n {
                return Err(i);
            }
            let key = |p: usize| -> u16 { ((data[p] as u16) << 8) | data[p + 1] as u16 };
            let l = jamo_lookup(&KR_L, key(i + 2));
            let v = jamo_lookup(&KR_V, key(i + 4));
            let t3 = jamo_lookup(&KR_T, key(i + 6));
            match (l, v, t3) {
                (Some(l), Some(v), Some(t3)) => {
                    let cp = 0xAC00 + l * 588 + v * 28 + t3;
                    // canonical only when the syllable re-encodes to the same
                    // 8-byte composition (not to a direct 2-byte CP949 code)
                    let enc = u32_at(e + cp as usize);
                    if (enc >> 24) != 0xFF {
                        return Err(i);
                    }
                    let mbase = KRMULTI_BASE + 1 + 2 * (enc & 0x00FF_FFFF) as usize;
                    let hi = u32_at(mbase).to_be_bytes();
                    let lo = u32_at(mbase + 1).to_be_bytes();
                    if hi[..] != data[i..i + 4] || lo[..] != data[i + 4..i + 8] {
                        return Err(i);
                    }
                    push_cp(cp, out);
                    i += 8;
                    continue;
                }
                _ => return Err(i),
            }
        }
        let key = ((b as usize) << 8) | b2 as usize;
        let v = u32_at(t + key);
        if v == INVALID || !pair_is_canonical(e, v, key) {
            return Err(i);
        }
        push_cp(v, out);
        i += 2;
    }
    Ok(())
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod codec_tests;
