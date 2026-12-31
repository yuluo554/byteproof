//! `--as-of`：整个器官唯一的「现在」，没有缺省值。
//! 1:1 port of `cert_ledger/timebase.py`（Unix 秒 / 带时区 ISO-8601）。

use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};

#[derive(Debug, Clone)]
pub struct AsOf {
    #[allow(dead_code)]
    pub raw: String,
    pub seconds: i64,
}

impl AsOf {
    pub fn iso(&self) -> String {
        format_utc(self.seconds)
    }
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// 预计算的闰年天数。
fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant 的 civil_from_days（UTC 日历）。
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

/// 公历日期 → yarn 目数（1970-01-01 为 0）。
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn format_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86400);
    let rem = seconds.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y, m, d, hh, mm, ss
    )
}

pub fn add_days(seconds: i64, days: i64) -> i64 {
    seconds + days * 86400
}

fn all_digits(chars: &[char]) -> bool {
    !chars.is_empty() && chars.iter().all(|c| c.is_ascii_digit())
}

fn digits_val(chars: &[char]) -> i64 {
    let s: String = chars.iter().collect();
    s.parse::<i64>().unwrap_or(0)
}

/// 台账时间戳 -> 秒；不是 `YYYY-MM-DDTHH:MM:SSZ` 就返回 `None`。
pub fn parse_stamp(text: Option<&JsonValue>) -> Option<i64> {
    let value = match text {
        None => return None,
        Some(v) if !v.truthy() => return None,
        Some(v) => v,
    };
    let raw = py_str(value);
    let chars: Vec<char> = raw.chars().collect();
    // %Y-%m-%dT%H:%M:%SZ
    if chars.len() < 20 {
        return None;
    }
    if !all_digits(&chars[..4]) || chars[4] != '-' {
        return None;
    }
    // month: 1[0-2]|0[1-9]|[1-9]
    let mut pos = 5usize;
    let month = match take_field(&chars, &mut pos, |c| c.is_ascii_digit(), 1, 2) {
        Some(tok) => tok,
        None => return None,
    };
    let month: i64 = month.iter().collect::<String>().parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    if chars.get(pos) != Some(&'-') {
        return None;
    }
    pos += 1;
    let day_chars = match take_field(&chars, &mut pos, |c| c.is_ascii_digit(), 1, 2) {
        Some(tok) => tok,
        None => return None,
    };
    let day: i64 = day_chars.iter().collect::<String>().parse().ok()?;
    if chars.get(pos) != Some(&'T') {
        return None;
    }
    pos += 1;
    let hour_chars = take_field(&chars, &mut pos, |c| c.is_ascii_digit(), 1, 2)?;
    let hour: i64 = hour_chars.iter().collect::<String>().parse().ok()?;
    if chars.get(pos) != Some(&':') {
        return None;
    }
    pos += 1;
    let min_chars = take_field(&chars, &mut pos, |c| c.is_ascii_digit(), 1, 2)?;
    let minute: i64 = min_chars.iter().collect::<String>().parse().ok()?;
    if chars.get(pos) != Some(&':') {
        return None;
    }
    pos += 1;
    let sec_chars = take_field(&chars, &mut pos, |c| c.is_ascii_digit(), 1, 2)?;
    let second: i64 = sec_chars.iter().collect::<String>().parse().ok()?;
    if chars.get(pos) != Some(&'Z') {
        return None;
    }
    pos += 1;
    if pos != chars.len() {
        return None;
    }
    let year = digits_val(&chars[..4]);
    if year < 1 || year > 9999 {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second)
}

/// 取 1–max 位满足 `pred` 的字符；无那么长时取 1 位；不满足返回 None。
fn take_field(
    chars: &[char],
    pos: &mut usize,
    pred: fn(char) -> bool,
    min_len: usize,
    max_len: usize,
) -> Option<Vec<char>> {
    let mut out: Vec<char> = Vec::new();
    while out.len() < max_len && *pos < chars.len() && pred(chars[*pos]) {
        out.push(chars[*pos]);
        *pos += 1;
    }
    if out.len() < min_len {
        return None;
    }
    Some(out)
}

fn is_epoch(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let rest = if bytes[0] == b'-' { &bytes[1..] } else { bytes };
    !rest.is_empty() && rest.iter().all(|b| b.is_ascii_digit())
}

struct IsoMoment {
    offset: Option<i128>,
    naive_seconds: i64,
    micros: i128,
}

fn parse_hms_time(text: &str) -> Option<(i64, i64, i64, i128)> {
    // returns (h, m, s, micros)
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    // Find fraction start
    let mut frac: i128 = 0;
    let main_end = match chars.iter().position(|c| *c == '.' || *c == ',') {
        Some(idx) => {
            let digits: String = chars[idx + 1..].iter().collect();
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let mut padded = digits.clone();
            while padded.len() < 6 {
                padded.push('0');
            }
            frac = padded[..6].parse::<i128>().ok()?;
            idx
        }
        None => chars.len(),
    };
    let main: Vec<char> = chars[..main_end].to_vec();
    let extended = main.contains(&':');
    let (h, mi, s) = if extended {
        let parts: Vec<String> = main
            .split(|c| *c == ':')
            .map(|p| p.iter().collect())
            .collect();
        if parts.len() > 3 || parts.is_empty() {
            return None;
        }
        let h: i64 = parse_2digit(&parts[0])?;
        let mi: i64 = if parts.len() > 1 {
            parse_2digit(&parts[1])?
        } else {
            0
        };
        let s: i64 = if parts.len() > 2 {
            parse_2digit(&parts[2])?
        } else {
            0
        };
        (h, mi, s)
    } else {
        if main.len() % 2 != 0 || main.len() > 6 {
            return None;
        }
        let tok = |a: usize, b: usize| -> Option<i64> {
            let part: String = main[a..b].iter().collect();
            part.parse::<i64>().ok()
        };
        let h = tok(0, 2)?;
        let mi = if main.len() >= 4 { tok(2, 4)? } else { 0 };
        let s = if main.len() >= 6 { tok(4, 6)? } else { 0 };
        (h, mi, s)
    };
    if h > 23 || mi > 59 || s > 59 {
        return None;
    }
    Some((h, mi, s, frac))
}

fn parse_2digit(text: &str) -> Option<i64> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() || chars.len() > 2 || !chars.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

fn parse_offset(text: &str) -> Option<i128> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let sign: i128 = match chars[0] {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let rest: String = chars[1..].iter().collect();
    let (h, m, s, frac) = parse_hms_time(&rest)?;
    if m >= 60 || s >= 60 {
        return None;
    }
    let total = sign
        * (((h as i128) * 3600 + (m as i128) * 60 + (s as i128)) * 1_000_000 + frac);
    if total.abs() >= 24 * 3600 * 1_000_000 {
        return None;
    }
    Some(total)
}

/// `datetime.fromisoformat` 的常见形状（日期 + 可选时间 + 可选时区）。
fn parse_iso(text: &str) -> Option<IsoMoment> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 8 {
        return None;
    }
    // date
    let (year, month, day, mut pos): (i64, i64, i64, usize) = if chars.len() >= 10
        && chars[4] == '-'
        && chars[7] == '-'
        && all_digits(&chars[..4])
        && all_digits(&chars[5..7])
        && all_digits(&chars[8..10])
    {
        (
            digits_val(&chars[..4]),
            digits_val(&chars[5..7]),
            digits_val(&chars[8..10]),
            10,
        )
    } else if all_digits(&chars[..8]) {
        (
            digits_val(&chars[..4]),
            digits_val(&chars[4..6]),
            digits_val(&chars[6..8]),
            8,
        )
    } else {
        return None;
    };
    if year < 1 || year > 9999 || month < 1 || month > 12 {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }

    let mut hour = 0i64;
    let mut minute = 0i64;
    let mut second = 0i64;
    let mut micros: i128 = 0;
    let mut offset: Option<i128> = None;

    if pos < chars.len() {
        // separator (single character)
        pos += 1;
        let rest: String = chars[pos..].iter().collect();
        // split timezone
        let mut tz_start = rest.len();
        for (i, c) in rest.char_indices() {
            if matches!(c, '+' | '-' | 'Z' | 'z') {
                tz_start = i;
                break;
            }
        }
        let time_part = &rest[..tz_start];
        let tz_part = &rest[tz_start..];
        if time_part.is_empty() {
            return None;
        }
        let (h, mi, s, frac) = parse_hms_time(time_part)?;
        hour = h;
        minute = mi;
        second = s;
        micros = frac;
        if !tz_part.is_empty() {
            let tz_chars: Vec<char> = tz_part.chars().collect();
            if tz_chars.len() == 1 && (tz_chars[0] == 'Z' || tz_chars[0] == 'z') {
                offset = Some(0);
            } else {
                offset = Some(parse_offset(tz_part)?);
            }
        }
    }

    let naive = days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second;
    Some(IsoMoment { offset, naive_seconds: naive, micros })
}

/// Unix 秒或带时区的 ISO-8601；无时区/无法解析 -> `ValueError`（退出码 2）。
pub fn parse_as_of(value: Option<&JsonValue>) -> Result<AsOf, OrganError> {
    let text = match value {
        None | Some(JsonValue::Null) => String::new(),
        Some(v) => py_strip(&py_str(v)).to_string(),
    };
    if text.is_empty() {
        return Err(OrganError::value_error("as_of 必填：没有「当前时间」缺省值"));
    }
    let raw = py_str(value.unwrap());
    if is_epoch(&text) {
        let seconds: i64 = text.parse::<i64>().unwrap_or(0);
        return Ok(AsOf { raw, seconds });
    }
    let candidate = if text.ends_with('Z') || text.ends_with('z') {
        format!("{}+00:00", &text[..text.len() - 1])
    } else {
        text.clone()
    };
    let moment = match parse_iso(&candidate) {
        Some(m) => m,
        None => {
            return Err(OrganError::value_error(format!(
                "as_of 无法解析：期望 Unix 秒或 ISO-8601（如 1900000000 或 2030-03-17T17:46:40Z），收到 {}",
                py_repr_str(&text)
            )))
        }
    };
    let offset = match moment.offset {
        Some(o) => o,
        None => {
            return Err(OrganError::value_error(format!(
                "as_of 缺少时区：{} 没有偏移，请写成 2030-03-17T17:46:40Z 或带 +00:00 的形式",
                py_repr_str(&text)
            )))
        }
    };
    let epoch_micros = (moment.naive_seconds as i128) * 1_000_000 + moment.micros - offset;
    let seconds = (epoch_micros / 1_000_000) as i64;
    Ok(AsOf { raw, seconds })
}
