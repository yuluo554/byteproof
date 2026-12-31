//! Organ testdeck: test history ledger.
//!
//! 1:1 port of src/byteproof/auditors/testdeck/{spec,core,facts,judge,api}.py.
//! Seven modes (junit / ingest / flaky / slow / diff / views / gate), exact
//! rational arithmetic (Fraction) for rates / percentiles / regression ratio,
//! byte-exact Python messages.

use crate::records::{ev, rec, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::ledger::Record;
use std::cmp::Ordering;

// ------------------------------------------------------------------ spec
const MODES: [&str; 7] = ["junit", "ingest", "flaky", "slow", "diff", "views", "gate"];
const DEFAULT_MODE: &str = "views";

const STATUS_PASS: &str = "pass";
const STATUS_FAIL: &str = "fail";
const STATUS_SKIP: &str = "skip";
const STATUSES: [&str; 4] = ["pass", "fail", "skip", "missing"];

const BAD_XML: &str = "bad_xml";
const BAD_ENCODING: &str = "bad_encoding";
const NO_TESTSUITE: &str = "no_testsuite";
const REASONS: [&str; 4] = [BAD_XML, BAD_ENCODING, NO_TESTSUITE, "unreadable"];

const DEGRADED_BAD_TIME: &str = "bad_time";
const DEGRADED_MISSING_NAME: &str = "missing_name";
const DEGRADED_STARTED_AT: &str = "started_at_missing";
const DEGRADED_BAD_COMMIT: &str = "bad_commit";
const DEGRADED_REASONS: [&str; 4] = [
    DEGRADED_BAD_TIME,
    DEGRADED_MISSING_NAME,
    DEGRADED_STARTED_AT,
    DEGRADED_BAD_COMMIT,
];

const MAX_XML_CHARS: usize = 8 * 1024 * 1024;
const DTD_REJECTED: &str = "dtd_forbidden";
const OVERSIZE: &str = "oversize";

const COUNT_FIELDS: [&str; 4] = ["tests", "failures", "errors", "skipped"];

const FW_UNKNOWN: &str = "unknown";
const NAME_HINTS: [(&str, &str); 3] = [
    ("pytest", "pytest"),
    ("gotestsum", "gotestsum"),
    ("playwright", "playwright"),
];
const PROPERTY_HINTS: [(&str, &str); 1] = [("go.version", "gotestsum")];
const FILENAME_HINTS: [(&str, &str); 3] = [
    ("gotestsum", "gotestsum"),
    ("playwright", "playwright"),
    ("junit", "pytest"),
];

const LABEL_STABLE: &str = "stable";
const LABEL_FLAKY: &str = "flaky";
const LABEL_BROKEN: &str = "broken";

const NEW_FAILURES: &str = "new-failures";
const FIXED: &str = "fixed";
const STILL_FAILING: &str = "still-failing";
const UNCHANGED: &str = "unchanged";
const CLASS_ORDER: [&str; 4] = [NEW_FAILURES, FIXED, STILL_FAILING, UNCHANGED];

const NOTE_UNDEFINED_BASE: &str = "undefined_base";
const NOTE_MISSING_WINDOW: &str = "missing_window";
const LABEL_SINGLE_SAMPLE: &str = "single_sample";
const LABEL_INSUFFICIENT_HISTORY: &str = "insufficient_history";

const RENDER_PRECISION: usize = 80;

const R_JUNIT_FILE: &str = "td-junit-file-reason";
const R_JUNIT_DEGRADED: &str = "td-junit-degraded";
const R_JUNIT_FRAMEWORK: &str = "td-junit-framework";
const R_FLAKY: &str = "td-flaky-label";
const R_FLAKY_SUMMARY: &str = "td-flaky-summary";
const R_SLOW: &str = "td-slow-regression";
const R_SLOW_SAMPLE: &str = "td-slow-sample-label";
const R_SLOW_SUMMARY: &str = "td-slow-summary";
const R_DIFF: &str = "td-diff-class";
const R_DIFF_SUMMARY: &str = "td-diff-summary";
const R_INGEST_REPORT: &str = "td-ingest-report";
const R_INGEST_MISSING: &str = "td-ingest-missing";
const R_TREE: &str = "td-tree-order";
const R_SUMMARY: &str = "td-view-summary";
const R_GATE: &str = "td-gate";
const R_VIEW_DEGRADE: &str = "td-view-degrade";
const R_SUMMARY_RULE: &str = "td-summary";

const SUMMARY_FIELDS: [&str; 6] = ["total", "fail", "skip", "flaky", "broken", "slow"];

// ------------------------------------------------------------------ python helpers
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            out.push(&s[start..i]);
            let mut next_start = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = iter.peek() {
                    iter.next();
                    next_start = j + 1;
                }
            }
            start = next_start;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Python int(x).
fn py_int(v: &JsonValue) -> Result<i64, OrganError> {
    match v {
        JsonValue::Int(i) => Ok(*i),
        JsonValue::Bool(b) => Ok(if *b { 1 } else { 0 }),
        JsonValue::BigInt(s) => s
            .parse::<i64>()
            .map_err(|_| OrganError::value_error("Python int too large to convert to C ssize_t")),
        JsonValue::Float(f) => {
            if f.is_nan() {
                return Err(OrganError::value_error(
                    "cannot convert float NaN to integer",
                ));
            }
            if f.is_infinite() {
                return Err(OrganError::input(
                    "OverflowError",
                    "cannot convert float infinity to integer",
                ));
            }
            Ok(f.trunc() as i64)
        }
        JsonValue::Str(s) => py_int_str(s),
        other => Err(OrganError::input(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                other.type_name()
            ),
        )),
    }
}

fn py_int_str(s: &str) -> Result<i64, OrganError> {
    let bad = || {
        OrganError::value_error(format!(
            "invalid literal for int() with base 10: {}",
            py_repr_str(s)
        ))
    };
    let t = py_strip(s);
    let chars: Vec<char> = t.chars().collect();
    if chars.is_empty() {
        return Err(bad());
    }
    let mut i = 0usize;
    let mut neg = false;
    if chars[i] == '+' || chars[i] == '-' {
        neg = chars[i] == '-';
        i += 1;
    }
    let mut digits = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c == '_' {
            if digits.is_empty()
                || !chars
                    .get(i + 1)
                    .map(|x| x.is_ascii_digit())
                    .unwrap_or(false)
            {
                return Err(bad());
            }
        } else {
            return Err(bad());
        }
        i += 1;
    }
    if digits.is_empty() {
        return Err(bad());
    }
    let parsed: i128 = digits.parse().map_err(|_| bad())?;
    let value = if neg { -parsed } else { parsed };
    if value > i64::MAX as i128 || value < i64::MIN as i128 {
        return Err(bad());
    }
    Ok(value as i64)
}

fn rank(v: &JsonValue) -> u8 {
    match v {
        JsonValue::Null => 0,
        JsonValue::Bool(_) | JsonValue::Int(_) | JsonValue::Float(_) | JsonValue::BigInt(_) => 1,
        JsonValue::Str(_) => 2,
        JsonValue::Array(_) => 3,
        JsonValue::Object(_) => 4,
    }
}

fn as_num(v: &JsonValue) -> Option<f64> {
    match v {
        JsonValue::Int(i) => Some(*i as f64),
        JsonValue::BigInt(s) => s.parse::<f64>().ok(),
        JsonValue::Float(f) => Some(*f),
        JsonValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Approximate Python total ordering of JSON values (used only for sorting).
fn py_key_cmp(a: &JsonValue, b: &JsonValue) -> Ordering {
    match (a, b) {
        (JsonValue::Str(x), JsonValue::Str(y)) => x.cmp(y),
        (JsonValue::Null, JsonValue::Null) => Ordering::Equal,
        _ => {
            if rank(a) == 1 && rank(b) == 1 {
                match (as_num(a), as_num(b)) {
                    (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
                    _ => Ordering::Equal,
                }
            } else {
                rank(a).cmp(&rank(b))
            }
        }
    }
}

fn inc(counts: &mut Vec<(String, i64)>, key: &str) {
    if let Some(e) = counts.iter_mut().find(|(k, _)| k == key) {
        e.1 += 1;
    } else {
        counts.push((key.to_string(), 1));
    }
}

fn obj_from_pairs(pairs: &[(String, i64)]) -> JsonValue {
    JsonValue::obj_owned(
        pairs
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
            .collect(),
    )
}

fn opt_str_json(o: &Option<String>) -> JsonValue {
    match o {
        Some(s) => JsonValue::str(s.clone()),
        None => JsonValue::Null,
    }
}

// ------------------------------------------------------------------ Fraction (exact rational)
#[derive(Clone, Copy, Debug)]
struct Frac {
    n: i128,
    d: i128,
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl Frac {
    fn new(n: i128, d: i128) -> Frac {
        let mut n = n;
        let mut d = d;
        if d < 0 {
            n = -n;
            d = -d;
        }
        let g = gcd_i128(n, d);
        if g > 1 {
            n /= g;
            d /= g;
        }
        Frac { n, d }
    }
    fn int(n: i128) -> Frac {
        Frac { n, d: 1 }
    }
    fn zero() -> Frac {
        Frac { n: 0, d: 1 }
    }
    fn add(self, o: Frac) -> Frac {
        Frac::new(self.n * o.d + o.n * self.d, self.d * o.d)
    }
    fn sub(self, o: Frac) -> Frac {
        Frac::new(self.n * o.d - o.n * self.d, self.d * o.d)
    }
    fn mul(self, o: Frac) -> Frac {
        Frac::new(self.n * o.n, self.d * o.d)
    }
    fn div(self, o: Frac) -> Frac {
        Frac::new(self.n * o.d, self.d * o.n)
    }
    fn is_zero(&self) -> bool {
        self.n == 0
    }
    fn floor_i(&self) -> i128 {
        self.n.div_euclid(self.d)
    }
    fn ceil_i(&self) -> i128 {
        -((-self.n).div_euclid(self.d))
    }
    fn cmp_f(&self, o: &Frac) -> Ordering {
        (self.n * o.d).cmp(&(o.n * self.d))
    }
}

impl PartialEq for Frac {
    fn eq(&self, o: &Frac) -> bool {
        self.n == o.n && self.d == o.d
    }
}
impl Eq for Frac {}
impl PartialOrd for Frac {
    fn partial_cmp(&self, o: &Frac) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Frac {
    fn cmp(&self, o: &Frac) -> Ordering {
        self.cmp_f(o)
    }
}

fn parse_digits_u(s: &str) -> Option<i128> {
    if s.is_empty() {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut digits = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c == '_' {
            if digits.is_empty() || i + 1 >= chars.len() || !chars[i + 1].is_ascii_digit() {
                return None;
            }
        } else {
            return None;
        }
        i += 1;
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i128>().ok()
}

/// Python Fraction(str) parser (sign, decimal / exponent, num/den, underscores).
fn parse_fraction_str(orig: &str) -> Result<Frac, OrganError> {
    let err = || {
        OrganError::value_error(format!(
            "Invalid literal for Fraction: {}",
            py_repr_str(orig)
        ))
    };
    let t = py_strip(orig);
    if t.is_empty() {
        return Err(err());
    }
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0usize;
    let mut sign: i128 = 1;
    if chars[i] == '+' || chars[i] == '-' {
        if chars[i] == '-' {
            sign = -1;
        }
        i += 1;
    }
    let rest: String = chars[i..].iter().collect();
    if let Some(pos) = rest.find('/') {
        let num_s = rest[..pos].trim_matches(is_py_space);
        let den_s = rest[pos + 1..].trim_matches(is_py_space);
        let num = match parse_digits_u(num_s) {
            Some(v) => v,
            None => return Err(err()),
        };
        let den = match parse_digits_u(den_s) {
            Some(v) => v,
            None => return Err(err()),
        };
        if den == 0 {
            return Err(OrganError::input(
                "ZeroDivisionError",
                format!("Fraction({}, 0)", sign * num),
            ));
        }
        return Ok(Frac::new(sign * num, den));
    }
    let cc: Vec<char> = rest.chars().collect();
    let mut j = 0usize;
    let mut int_part = String::new();
    let mut frac_part = String::new();
    let mut saw_digit = false;
    while j < cc.len() && (cc[j].is_ascii_digit() || cc[j] == '_') {
        if cc[j] == '_' {
            if int_part.is_empty() || !cc.get(j + 1).map(|c| c.is_ascii_digit()).unwrap_or(false) {
                return Err(err());
            }
        } else {
            saw_digit = true;
            int_part.push(cc[j]);
        }
        j += 1;
    }
    if j < cc.len() && cc[j] == '.' {
        j += 1;
        while j < cc.len() && (cc[j].is_ascii_digit() || cc[j] == '_') {
            if cc[j] == '_' {
                if frac_part.is_empty()
                    || !cc.get(j + 1).map(|c| c.is_ascii_digit()).unwrap_or(false)
                {
                    return Err(err());
                }
            } else {
                saw_digit = true;
                frac_part.push(cc[j]);
            }
            j += 1;
        }
    }
    if !saw_digit {
        return Err(err());
    }
    let mut exp: i64 = 0;
    if j < cc.len() && (cc[j] == 'e' || cc[j] == 'E') {
        j += 1;
        let mut eneg = false;
        if j < cc.len() && (cc[j] == '+' || cc[j] == '-') {
            eneg = cc[j] == '-';
            j += 1;
        }
        let mut ed = String::new();
        while j < cc.len() && (cc[j].is_ascii_digit() || cc[j] == '_') {
            if cc[j] == '_' {
                if ed.is_empty() || !cc.get(j + 1).map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    return Err(err());
                }
            } else {
                ed.push(cc[j]);
            }
            j += 1;
        }
        if ed.is_empty() {
            return Err(err());
        }
        let v: i64 = match ed.parse() {
            Ok(v) => v,
            Err(_) => return Err(err()),
        };
        exp = if eneg { -v } else { v };
    }
    if j != cc.len() {
        return Err(err());
    }
    if exp.abs() > 200 {
        return Err(err());
    }
    let mut digits = String::new();
    digits.push_str(&int_part);
    let frac_len = frac_part.len() as i64;
    digits.push_str(&frac_part);
    let trimmed = digits.trim_start_matches('0');
    let digits = if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    };
    let mut exp10 = exp - frac_len;
    let mut num: i128 = match digits.parse::<i128>() {
        Ok(v) => v,
        Err(_) => return Err(err()),
    };
    let mut den: i128 = 1;
    while exp10 > 0 {
        num = match num.checked_mul(10) {
            Some(v) => v,
            None => return Err(err()),
        };
        exp10 -= 1;
    }
    while exp10 < 0 {
        den = match den.checked_mul(10) {
            Some(v) => v,
            None => return Err(err()),
        };
        exp10 += 1;
    }
    Ok(Frac::new(sign * num, den))
}

fn as_fraction(v: &JsonValue) -> Result<Frac, OrganError> {
    if let JsonValue::Float(_) = v {
        return Err(OrganError::input(
            "TypeError",
            "阈值不得用 float 传入（浮点会让边界判定掷硬币）",
        ));
    }
    parse_fraction_str(&py_str(v))
}

/// Minimal unsigned big integer (base 1e9) for exact decimal expansion.
#[derive(Clone, Debug)]
struct Big(Vec<u32>);

impl Big {
    fn from_u128(mut v: u128) -> Big {
        let mut limbs: Vec<u32> = Vec::new();
        if v == 0 {
            return Big(vec![0]);
        }
        while v > 0 {
            limbs.push((v % 1_000_000_000) as u32);
            v /= 1_000_000_000;
        }
        Big(limbs)
    }
    fn mul_small(&mut self, m: u32) {
        let mut carry: u64 = 0;
        for limb in self.0.iter_mut() {
            let cur = (*limb as u64) * (m as u64) + carry;
            *limb = (cur % 1_000_000_000) as u32;
            carry = cur / 1_000_000_000;
        }
        while carry > 0 {
            self.0.push((carry % 1_000_000_000) as u32);
            carry /= 1_000_000_000;
        }
    }
    fn to_dec_string(&self) -> String {
        let n = self.0.len();
        let mut out = String::new();
        out.push_str(&self.0[n - 1].to_string());
        for i in (0..n - 1).rev() {
            out.push_str(&format!("{:09}", self.0[i]));
        }
        out
    }
}

fn decimal_fixed(n: i128, d: i128) -> String {
    let mut a: u32 = 0;
    let mut b: u32 = 0;
    let mut dd = d;
    while dd % 2 == 0 {
        dd /= 2;
        a += 1;
    }
    while dd % 5 == 0 {
        dd /= 5;
        b += 1;
    }
    let scale = if a > b { a } else { b } as i64;
    let neg = n < 0;
    let mut big = Big::from_u128(n.unsigned_abs());
    for _ in 0..(scale as u32 - a) {
        big.mul_small(2);
    }
    for _ in 0..(scale as u32 - b) {
        big.mul_small(5);
    }
    let digits = big.to_dec_string();
    let prec = RENDER_PRECISION;
    let (coeff, exp) = if digits.len() <= prec {
        (digits, -scale)
    } else {
        let k = (digits.len() - prec) as i64;
        let keep: String = digits[..prec].to_string();
        let rest = &digits[prec..];
        let first = rest.as_bytes()[0] - b'0';
        let round_up = if first > 5 {
            true
        } else if first < 5 {
            false
        } else {
            let tail_nonzero = rest[1..].chars().any(|c| c != '0');
            if tail_nonzero {
                true
            } else {
                keep.as_bytes()[prec - 1] % 2 == 1
            }
        };
        let mut v: Vec<u8> = keep.into_bytes();
        if round_up {
            let mut i = v.len();
            let mut carry = true;
            while carry && i > 0 {
                i -= 1;
                if v[i] == b'9' {
                    v[i] = b'0';
                } else {
                    v[i] += 1;
                    carry = false;
                }
            }
            if carry {
                v.insert(0, b'1');
            }
        }
        let mut c = String::from_utf8(v).unwrap();
        let mut exp = k - scale;
        if c.len() > prec {
            c.pop();
            exp += 1;
        }
        (c, exp)
    };
    format_fixed(neg, &coeff, exp)
}

fn format_fixed(neg: bool, digits: &str, exp: i64) -> String {
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if exp >= 0 {
        out.push_str(digits);
        for _ in 0..exp {
            out.push('0');
        }
    } else {
        let point = digits.len() as i64 + exp;
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(digits);
        } else {
            let p = point as usize;
            out.push_str(&digits[..p]);
            out.push('.');
            out.push_str(&digits[p..]);
        }
    }
    out
}

/// core.render_exact: Fraction -> terminating decimal or p/q.
fn render_exact(v: Option<Frac>) -> Option<String> {
    let f = v?;
    if f.d == 1 {
        return Some(f.n.to_string());
    }
    let mut reduced = f.d;
    for prime in [2i128, 5i128].iter() {
        while reduced % prime == 0 {
            reduced /= prime;
        }
    }
    if reduced != 1 {
        return Some(format!("{}/{}", f.n, f.d));
    }
    Some(decimal_fixed(f.n, f.d))
}

fn mean_fraction(total: i64, count: i64) -> Option<Frac> {
    if count == 0 {
        return None;
    }
    Some(Frac::new(total as i128, count as i128))
}

// ------------------------------------------------------------------ base64 (binascii strict mode)
fn b64_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn emit_quad(out: &mut Vec<u8>, quad: &[u8], n: usize) {
    match n {
        2 => out.push((quad[0] << 2) | (quad[1] >> 4)),
        3 => {
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push(((quad[1] & 0x0f) << 4) | (quad[2] >> 2));
        }
        4 => {
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push(((quad[1] & 0x0f) << 4) | (quad[2] >> 2));
            out.push(((quad[2] & 0x03) << 6) | quad[3]);
        }
        _ => {}
    }
}

fn a2b_base64_strict(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::with_capacity(data.len() / 4 * 3 + 3);
    let mut quad: [u8; 4] = [0; 4];
    let mut quad_pos = 0usize;
    let mut padding = 0usize;
    let mut total_data = 0usize;
    let mut seen_pad_quad = false;
    for &b in data {
        if b == b'=' {
            if quad_pos == 0 {
                if total_data == 0 {
                    return Err("Leading padding not allowed".to_string());
                }
                return Err("Excess padding not allowed".to_string());
            }
            padding += 1;
            if padding > 4 - quad_pos {
                return Err("Excess padding not allowed".to_string());
            }
            if quad_pos + padding == 4 {
                emit_quad(&mut out, &quad, quad_pos);
                quad_pos = 0;
                padding = 0;
                seen_pad_quad = true;
            }
            continue;
        }
        let val = match b64_val(b) {
            Some(v) => v,
            None => return Err("Only base64 data is allowed".to_string()),
        };
        if padding > 0 {
            return Err("Discontinuous padding not allowed".to_string());
        }
        if seen_pad_quad && quad_pos == 0 {
            return Err("Excess data after padding".to_string());
        }
        quad[quad_pos] = val;
        quad_pos += 1;
        total_data += 1;
        if quad_pos == 4 {
            emit_quad(&mut out, &quad, 4);
            quad_pos = 0;
        }
    }
    if quad_pos == 0 && padding == 0 {
        return Ok(out);
    }
    if quad_pos == 1 {
        return Err(format!(
            "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a multiple of 4",
            total_data
        ));
    }
    Err("Incorrect padding".to_string())
}

fn decode_bytes_b64(value: &JsonValue) -> Result<Vec<u8>, OrganError> {
    let s = match value {
        JsonValue::Str(s) => s,
        _ => return Err(OrganError::value_error("bytes_b64 必须是 base64 字符串")),
    };
    if s.chars().any(|c| (c as u32) > 0x7f) {
        return Err(OrganError::value_error(
            "bytes_b64 不是合法 base64：string argument should contain only ASCII characters",
        ));
    }
    match a2b_base64_strict(s.as_bytes()) {
        Ok(v) => Ok(v),
        Err(msg) => Err(OrganError::value_error(format!(
            "bytes_b64 不是合法 base64：{}",
            msg
        ))),
    }
}

// ------------------------------------------------------------------ XML parser (expat subset)
#[derive(Debug, Clone)]
struct XNode {
    tag: String,
    attrs: Vec<(String, String)>,
    children: Vec<XNode>,
    text: String,
}

impl XNode {
    fn get(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

type XRes<T> = Result<T, ()>;

fn valid_xml_char(v: u32) -> XRes<char> {
    let ok = v == 0x9
        || v == 0xa
        || v == 0xd
        || (0x20..=0xd7ff).contains(&v)
        || (0xe000..=0xfffd).contains(&v)
        || (0x10000..=0x10ffff).contains(&v);
    if !ok {
        return Err(());
    }
    char::from_u32(v).ok_or(())
}

fn check_char(c: char) -> XRes<()> {
    let u = c as u32;
    if u < 0x20 && u != 0x9 && u != 0xa && u != 0xd {
        return Err(());
    }
    if u == 0xfffe || u == 0xffff {
        return Err(());
    }
    Ok(())
}

fn decode_entity(ent: &str) -> XRes<char> {
    match ent {
        "amp" => Ok('&'),
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "quot" => Ok('"'),
        "apos" => Ok('\''),
        _ => {
            if let Some(rest) = ent.strip_prefix("#x") {
                if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(());
                }
                let v = u32::from_str_radix(rest, 16).map_err(|_| ())?;
                valid_xml_char(v)
            } else if let Some(rest) = ent.strip_prefix('#') {
                if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
                    return Err(());
                }
                let v: u32 = rest.parse().map_err(|_| ())?;
                valid_xml_char(v)
            } else {
                Err(())
            }
        }
    }
}

fn decode_text_raw(raw: &str, attr: bool) -> XRes<String> {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        check_char(c)?;
        if c == '&' {
            let mut ent = String::new();
            let mut closed = false;
            while let Some(&nc) = it.peek() {
                it.next();
                if nc == ';' {
                    closed = true;
                    break;
                }
                if ent.len() > 12 || nc == '&' || nc == '<' || nc.is_whitespace() {
                    return Err(());
                }
                ent.push(nc);
            }
            if !closed {
                return Err(());
            }
            out.push(decode_entity(&ent)?);
        } else if c == '\r' {
            if it.peek() == Some(&'\n') {
                it.next();
            }
            out.push(if attr { ' ' } else { '\n' });
        } else if attr && (c == '\n' || c == '\t') {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

fn normalize_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            if it.peek() == Some(&'\n') {
                it.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

struct XmlParser<'a> {
    s: &'a str,
    i: usize,
    ns: Vec<Vec<(String, String)>>,
}

impl<'a> XmlParser<'a> {
    fn new(s: &'a str) -> XmlParser<'a> {
        let ns: Vec<Vec<(String, String)>> = vec![vec![(
            "xml".to_string(),
            "http://www.w3.org/XML/1998/namespace".to_string(),
        )]];
        XmlParser { s, i: 0, ns }
    }
    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }
    fn starts_with(&self, pat: &str) -> bool {
        self.s[self.i..].starts_with(pat)
    }
    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' || c == '\n' || c == '\r' {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }
    fn lookup_ns(&self, prefix: &str) -> Option<&str> {
        for scope in self.ns.iter().rev() {
            for (p, u) in scope.iter().rev() {
                if p == prefix {
                    return Some(u.as_str());
                }
            }
        }
        None
    }
    fn read_name(&mut self) -> XRes<String> {
        let start = self.i;
        let first = self.peek().ok_or(())?;
        if !(first.is_alphabetic() || first == '_' || first == ':') {
            return Err(());
        }
        self.i += first.len_utf8();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '\u{b7}') {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
        Ok(self.s[start..self.i].to_string())
    }
    fn skip_comment(&mut self) -> XRes<()> {
        self.i += 4;
        let rest = &self.s[self.i..];
        match rest.find("-->") {
            Some(p) => {
                let content = &rest[..p];
                if content.contains("--") || content.ends_with('-') {
                    return Err(());
                }
                self.i += p + 3;
                Ok(())
            }
            None => Err(()),
        }
    }
    fn skip_pi(&mut self) -> XRes<()> {
        self.i += 2;
        let rest = &self.s[self.i..];
        match rest.find("?>") {
            Some(p) => {
                self.i += p + 2;
                Ok(())
            }
            None => Err(()),
        }
    }
    fn skip_misc(&mut self) -> XRes<()> {
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<?") {
                self.skip_pi()?;
            } else {
                break;
            }
        }
        Ok(())
    }
    fn resolve_name(&self, raw: &str, is_attr: bool) -> XRes<String> {
        if let Some(pos) = raw.find(':') {
            let prefix = &raw[..pos];
            let local = &raw[pos + 1..];
            if prefix.is_empty() || local.is_empty() || local.contains(':') {
                return Err(());
            }
            let uri = self.lookup_ns(prefix).ok_or(())?.to_string();
            Ok(format!("{{{}}}{}", uri, local))
        } else {
            if is_attr {
                return Ok(raw.to_string());
            }
            match self.lookup_ns("") {
                Some(u) if !u.is_empty() => Ok(format!("{{{}}}{}", u, raw)),
                _ => Ok(raw.to_string()),
            }
        }
    }
    fn parse_element(&mut self) -> XRes<XNode> {
        if self.peek() != Some('<') {
            return Err(());
        }
        self.i += 1;
        let raw_name = self.read_name()?;
        let mut raw_attrs: Vec<(String, String)> = Vec::new();
        let self_closing: bool;
        loop {
            self.skip_ws();
            if self.eof() {
                return Err(());
            }
            if self.starts_with("/>") {
                self.i += 2;
                self_closing = true;
                break;
            }
            if self.peek() == Some('>') {
                self.i += 1;
                self_closing = false;
                break;
            }
            let an = self.read_name()?;
            self.skip_ws();
            if self.peek() != Some('=') {
                return Err(());
            }
            self.i += 1;
            self.skip_ws();
            let q = self.peek().ok_or(())?;
            if q != '"' && q != '\'' {
                return Err(());
            }
            self.i += 1;
            let vstart = self.i;
            loop {
                let c = self.peek().ok_or(())?;
                if c == q {
                    break;
                }
                if c == '<' {
                    return Err(());
                }
                self.i += c.len_utf8();
            }
            let raw = &self.s[vstart..self.i];
            self.i += 1;
            let val = decode_text_raw(raw, true)?;
            if raw_attrs.iter().any(|(k, _)| *k == an) {
                return Err(());
            }
            raw_attrs.push((an, val));
        }
        let mut scope: Vec<(String, String)> = Vec::new();
        for (k, v) in raw_attrs.iter() {
            if k == "xmlns" {
                scope.push((String::new(), v.clone()));
            } else if let Some(rest) = k.strip_prefix("xmlns:") {
                if rest.is_empty() || rest.contains(':') {
                    return Err(());
                }
                scope.push((rest.to_string(), v.clone()));
            }
        }
        self.ns.push(scope);
        let tag = match self.resolve_name(&raw_name, false) {
            Ok(t) => t,
            Err(_) => {
                self.ns.pop();
                return Err(());
            }
        };
        let mut attrs: Vec<(String, String)> = Vec::new();
        for (k, v) in raw_attrs.into_iter() {
            if k == "xmlns" || k.starts_with("xmlns:") {
                continue;
            }
            let name = match self.resolve_name(&k, true) {
                Ok(t) => t,
                Err(_) => {
                    self.ns.pop();
                    return Err(());
                }
            };
            if attrs.iter().any(|(x, _)| *x == name) {
                self.ns.pop();
                return Err(());
            }
            attrs.push((name, v));
        }
        let mut node = XNode {
            tag,
            attrs,
            children: Vec::new(),
            text: String::new(),
        };
        if !self_closing {
            loop {
                if self.eof() {
                    self.ns.pop();
                    return Err(());
                }
                if self.starts_with("</") {
                    self.i += 2;
                    let close_name = match self.read_name() {
                        Ok(n) => n,
                        Err(_) => {
                            self.ns.pop();
                            return Err(());
                        }
                    };
                    let close_tag = match self.resolve_name(&close_name, false) {
                        Ok(t) => t,
                        Err(_) => {
                            self.ns.pop();
                            return Err(());
                        }
                    };
                    self.skip_ws();
                    if self.peek() != Some('>') {
                        self.ns.pop();
                        return Err(());
                    }
                    self.i += 1;
                    if close_tag != node.tag {
                        self.ns.pop();
                        return Err(());
                    }
                    break;
                } else if self.starts_with("<!--") {
                    if self.skip_comment().is_err() {
                        self.ns.pop();
                        return Err(());
                    }
                } else if self.starts_with("<![CDATA[") {
                    self.i += 9;
                    let start = self.i;
                    match self.s[self.i..].find("]]>") {
                        Some(p) => {
                            let content = &self.s[start..start + p];
                            if node.children.is_empty() {
                                node.text.push_str(&normalize_newlines(content));
                            }
                            self.i = start + p + 3;
                        }
                        None => {
                            self.ns.pop();
                            return Err(());
                        }
                    }
                } else if self.starts_with("<?") {
                    if self.skip_pi().is_err() {
                        self.ns.pop();
                        return Err(());
                    }
                } else if self.starts_with("<!") {
                    self.ns.pop();
                    return Err(());
                } else if self.peek() == Some('<') {
                    match self.parse_element() {
                        Ok(child) => node.children.push(child),
                        Err(_) => {
                            self.ns.pop();
                            return Err(());
                        }
                    }
                } else {
                    let start = self.i;
                    while let Some(c) = self.peek() {
                        if c == '<' {
                            break;
                        }
                        self.i += c.len_utf8();
                    }
                    let raw = &self.s[start..self.i];
                    if raw.contains("]]>") {
                        self.ns.pop();
                        return Err(());
                    }
                    let txt = match decode_text_raw(raw, false) {
                        Ok(t) => t,
                        Err(_) => {
                            self.ns.pop();
                            return Err(());
                        }
                    };
                    if node.children.is_empty() {
                        node.text.push_str(&txt);
                    }
                }
            }
        }
        self.ns.pop();
        Ok(node)
    }
}

fn parse_document(text: &str) -> XRes<XNode> {
    let mut p = XmlParser::new(text);
    if p.starts_with("\u{feff}") {
        p.i += 3;
    }
    p.skip_misc()?;
    if p.eof() {
        return Err(());
    }
    if p.peek() != Some('<') {
        return Err(());
    }
    let root = p.parse_element()?;
    p.skip_misc()?;
    if !p.eof() {
        return Err(());
    }
    Ok(root)
}

// ------------------------------------------------------------------ core: model / identity / junit
fn localname(tag: &str) -> &str {
    if let Some(stripped) = tag.strip_prefix('{') {
        match stripped.rsplit_once('}') {
            Some((_, local)) => local,
            None => tag,
        }
    } else {
        tag
    }
}

fn is_hex40(s: &str) -> bool {
    s.len() == 40
        && s.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn is_special_decimal(t: &str) -> bool {
    let low: String = t.to_ascii_lowercase();
    let l = low.trim_start_matches(['+', '-']);
    l == "nan"
        || l == "inf"
        || l == "infinity"
        || l == "snan"
        || l.starts_with("nan")
        || l.starts_with("snan")
}

/// Parse a decimal literal into (neg, digits (no leading zeros), exp10).
fn parse_decimal_literal(t: &str) -> Option<(bool, String, i64)> {
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0usize;
    let mut neg = false;
    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
        neg = chars[i] == '-';
        i += 1;
    }
    let mut int_part = String::new();
    let mut frac_part = String::new();
    let mut saw_digit = false;
    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
        if chars[i] == '_' {
            if int_part.is_empty()
                || !chars
                    .get(i + 1)
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
            {
                return None;
            }
        } else {
            saw_digit = true;
            int_part.push(chars[i]);
        }
        i += 1;
    }
    if i < chars.len() && chars[i] == '.' {
        i += 1;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
            if chars[i] == '_' {
                if frac_part.is_empty()
                    || !chars
                        .get(i + 1)
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                {
                    return None;
                }
            } else {
                saw_digit = true;
                frac_part.push(chars[i]);
            }
            i += 1;
        }
    }
    if !saw_digit {
        return None;
    }
    let mut exp: i64 = 0;
    if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
        i += 1;
        let mut eneg = false;
        if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
            eneg = chars[i] == '-';
            i += 1;
        }
        let mut ed = String::new();
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
            if chars[i] == '_' {
                if ed.is_empty()
                    || !chars
                        .get(i + 1)
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                {
                    return None;
                }
            } else {
                ed.push(chars[i]);
            }
            i += 1;
        }
        if ed.is_empty() {
            return None;
        }
        let v: i64 = ed.parse().ok()?;
        exp = if eneg { -v } else { v };
    }
    if i != chars.len() {
        return None;
    }
    let frac_len = frac_part.len() as i64;
    let mut digits = String::new();
    digits.push_str(&int_part);
    digits.push_str(&frac_part);
    let trimmed = digits.trim_start_matches('0');
    let digits = if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    };
    Some((neg, digits, exp - frac_len))
}

/// core.seconds_to_ms: decimal seconds -> integer ms (ROUND_HALF_UP).
fn seconds_to_ms(value: &JsonValue) -> Result<Option<i64>, OrganError> {
    if value.is_null() {
        return Ok(None);
    }
    let text = py_str(value);
    let t = py_strip(&text);
    if t.is_empty() {
        return Ok(None);
    }
    let parsed = match parse_decimal_literal(t) {
        Some(p) => p,
        None => {
            if is_special_decimal(t) {
                return Err(OrganError::value_error(format!(
                    "not a finite number: {}",
                    value.py_repr()
                )));
            }
            return Err(OrganError::value_error(format!(
                "not a decimal number: {}",
                value.py_repr()
            )));
        }
    };
    let (neg, digits, exp10) = parsed;
    let e = exp10 + 3;
    let invalid = || OrganError::input("InvalidOperation", "[<class 'decimal.InvalidOperation'>]");
    if digits.len() > 28 {
        return Err(invalid());
    }
    let dval: i128 = digits.parse().map_err(|_| invalid())?;
    let mag: i128 = if dval == 0 {
        0
    } else if e >= 0 {
        if digits.len() as i64 + e > 28 {
            return Err(invalid());
        }
        let mut v = dval;
        for _ in 0..e {
            v *= 10;
        }
        v
    } else {
        let k = -e;
        if k > 31 {
            0
        } else {
            let mut pow: i128 = 1;
            for _ in 0..k {
                pow *= 10;
            }
            let q = dval / pow;
            let r = dval % pow;
            if r * 2 >= pow {
                q + 1
            } else {
                q
            }
        }
    };
    if mag >= 10000000000000000000000000000i128 {
        return Err(invalid());
    }
    let signed = if neg { -mag } else { mag };
    Ok(Some(signed as i64))
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Case {
    suite_name: String,
    classname: String,
    name: String,
    status: String,
    time_ms: Option<i64>,
    failure_type: String,
    failure_message: String,
    stack_first_line: String,
}

#[derive(Clone, Debug)]
struct Suite {
    name: String,
    tests: i64,
    failures: i64,
    errors: i64,
    skipped: i64,
    time_ms: Option<i64>,
    cases: Vec<Case>,
}

#[derive(Clone, Debug)]
struct Outcome {
    display_path: String,
    framework: String,
    reason: String,
    detail: String,
    branch: String,
    commit_sha: String,
    ci_run_id: String,
    started_at: String,
    suites: Vec<Suite>,
    degraded: Vec<(String, i64)>,
}

impl Outcome {
    fn blank(display_path: &str, reason: &str, detail: &str) -> Outcome {
        Outcome {
            display_path: display_path.to_string(),
            framework: FW_UNKNOWN.to_string(),
            reason: reason.to_string(),
            detail: detail.to_string(),
            branch: String::new(),
            commit_sha: String::new(),
            ci_run_id: String::new(),
            started_at: String::new(),
            suites: Vec::new(),
            degraded: Vec::new(),
        }
    }
    fn degraded_count(&self, reason: &str) -> i64 {
        self.degraded
            .iter()
            .find(|(k, _)| k == reason)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    }
    fn add_degraded(&mut self, reason: &str, n: i64) {
        if let Some(e) = self.degraded.iter_mut().find(|(k, _)| k == reason) {
            e.1 += n;
        } else {
            self.degraded.push((reason.to_string(), n));
        }
    }
}

fn match_hint(text: &str, hints: &[(&'static str, &'static str)]) -> Option<&'static str> {
    let lowered = text.to_lowercase();
    if lowered.is_empty() {
        return None;
    }
    for (needle, name) in hints.iter() {
        if lowered.contains(needle) {
            return Some(name);
        }
    }
    None
}

fn detect_framework(file_name: &JsonValue, names: &[String], properties: &[String]) -> String {
    for value in names {
        if let Some(hit) = match_hint(value, &NAME_HINTS) {
            return hit.to_string();
        }
    }
    for value in properties {
        if let Some(hit) = match_hint(value, &PROPERTY_HINTS) {
            return hit.to_string();
        }
    }
    let s = py_str(file_name).replace('\\', "/");
    let base = match s.rsplit_once('/') {
        Some((_, b)) => b.to_string(),
        None => s,
    };
    match match_hint(&base, &FILENAME_HINTS) {
        Some(hit) => hit.to_string(),
        None => FW_UNKNOWN.to_string(),
    }
}

fn first_attr(elem: &XNode, names: &[&str]) -> String {
    for name in names {
        if let Some(raw) = elem.get(name) {
            if !raw.is_empty() {
                return py_strip(raw).to_string();
            }
        }
    }
    String::new()
}

fn absorb_metadata(o: &mut Outcome, e: &XNode) {
    if o.branch.is_empty() {
        o.branch = first_attr(e, &["branch"]);
    }
    if o.commit_sha.is_empty() {
        o.commit_sha = first_attr(e, &["commit", "commit_sha"]);
    }
    if o.ci_run_id.is_empty() {
        o.ci_run_id = first_attr(e, &["ci_run_id", "ci-run-id", "run_id"]);
    }
    if o.started_at.is_empty() {
        o.started_at = first_attr(e, &["timestamp"]);
    }
}

fn new_suite(elem: &XNode, outcome: &mut Outcome) -> Suite {
    let mut suite = Suite {
        name: py_strip(elem.get("name").unwrap_or("")).to_string(),
        tests: 0,
        failures: 0,
        errors: 0,
        skipped: 0,
        time_ms: None,
        cases: Vec::new(),
    };
    if let Some(raw_time) = elem.get("time") {
        if !raw_time.is_empty() {
            match seconds_to_ms(&JsonValue::str(raw_time)) {
                Ok(v) => suite.time_ms = v,
                Err(_) => outcome.add_degraded(DEGRADED_BAD_TIME, 1),
            }
        }
    }
    suite
}

fn stack_first_line(text: &str) -> String {
    for line in py_splitlines(text) {
        let s = py_strip(line);
        if !s.is_empty() {
            return s.to_string();
        }
    }
    String::new()
}

fn case_kind(elem: &XNode) -> (String, String, String, String, String) {
    for child in elem.children.iter() {
        let tag = localname(&child.tag);
        let status = match tag {
            "failure" | "error" => STATUS_FAIL,
            "skipped" => STATUS_SKIP,
            _ => continue,
        };
        let failure_type = py_strip(child.get("type").unwrap_or("")).to_string();
        let failure_message = child.get("message").unwrap_or("").to_string();
        let stack = stack_first_line(&child.text);
        return (
            tag.to_string(),
            status.to_string(),
            failure_type,
            failure_message,
            stack,
        );
    }
    (
        String::new(),
        STATUS_PASS.to_string(),
        String::new(),
        String::new(),
        String::new(),
    )
}

fn absorb_case(elem: &XNode, outcome: &mut Outcome, suite_name: &str) -> (Option<Case>, String) {
    let (kind, status, failure_type, failure_message, stack) = case_kind(elem);
    let name = match elem.get("name") {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => {
            outcome.add_degraded(DEGRADED_MISSING_NAME, 1);
            return (None, kind);
        }
    };
    let mut time_ms = None;
    if let Some(raw_time) = elem.get("time") {
        if !raw_time.is_empty() {
            match seconds_to_ms(&JsonValue::str(raw_time)) {
                Ok(v) => time_ms = v,
                Err(_) => outcome.add_degraded(DEGRADED_BAD_TIME, 1),
            }
        }
    }
    let case = Case {
        suite_name: suite_name.to_string(),
        classname: py_strip(elem.get("classname").unwrap_or("")).to_string(),
        name,
        status,
        time_ms,
        failure_type,
        failure_message,
        stack_first_line: stack,
    };
    (Some(case), kind)
}

fn guard(text: &str) -> Option<&'static str> {
    if text.chars().count() > MAX_XML_CHARS {
        return Some(OVERSIZE);
    }
    let head: String = text.chars().take(4096).collect();
    if head.to_uppercase().contains("<!DOCTYPE") || text.to_uppercase().contains("<!ENTITY") {
        return Some(DTD_REJECTED);
    }
    None
}

fn parse_xml_text(text: &str, file_name: &JsonValue, display_path: &str) -> Outcome {
    let display = if !display_path.is_empty() {
        display_path.to_string()
    } else if file_name.truthy() {
        py_str(file_name)
    } else {
        "<xml>".to_string()
    };
    if py_strip(text).is_empty() {
        return Outcome::blank(&display, NO_TESTSUITE, "");
    }
    if let Some(detail) = guard(text) {
        return Outcome::blank(&display, BAD_XML, detail);
    }
    let root = match parse_document(text) {
        Ok(r) => r,
        Err(_) => return Outcome::blank(&display, BAD_XML, ""),
    };
    let root_tag = localname(&root.tag).to_string();
    if root_tag != "testsuites" && root_tag != "testsuite" {
        return Outcome::blank(&display, NO_TESTSUITE, "");
    }
    let mut outcome = Outcome::blank(&display, "", "");
    let mut names: Vec<String> = Vec::new();
    let mut properties: Vec<String> = Vec::new();
    let suite_elems: Vec<&XNode> = if root_tag == "testsuites" {
        names.push(py_strip(root.get("name").unwrap_or("")).to_string());
        absorb_metadata(&mut outcome, &root);
        root.children
            .iter()
            .filter(|c| localname(&c.tag) == "testsuite")
            .collect()
    } else {
        vec![&root]
    };
    for elem in suite_elems {
        let mut suite = new_suite(elem, &mut outcome);
        names.push(suite.name.clone());
        absorb_metadata(&mut outcome, elem);
        for child in elem.children.iter() {
            let tag = localname(&child.tag);
            if tag == "properties" {
                for prop in child.children.iter() {
                    if localname(&prop.tag) == "property" {
                        properties.push(prop.get("name").unwrap_or("").to_string());
                    }
                }
            } else if tag == "testcase" {
                let (case, kind) = absorb_case(child, &mut outcome, &suite.name);
                suite.tests += 1;
                if kind == "failure" {
                    suite.failures += 1;
                } else if kind == "error" {
                    suite.errors += 1;
                } else if kind == "skipped" {
                    suite.skipped += 1;
                }
                if let Some(c) = case {
                    suite.cases.push(c);
                }
            }
        }
        outcome.suites.push(suite);
    }
    if outcome.suites.is_empty() {
        return Outcome::blank(&display, NO_TESTSUITE, "");
    }
    outcome.framework = detect_framework(file_name, &names, &properties);
    if !outcome.commit_sha.is_empty() && !is_hex40(&outcome.commit_sha) {
        outcome.add_degraded(DEGRADED_BAD_COMMIT, 1);
        outcome.commit_sha.clear();
    }
    if outcome.started_at.is_empty() {
        outcome.add_degraded(DEGRADED_STARTED_AT, 1);
    }
    outcome
}

fn sniff_encoding(head: &[u8]) -> Option<String> {
    let mut idx = 0usize;
    while idx + 5 <= head.len() {
        if &head[idx..idx + 5] == b"<?xml" {
            // scan to matching '>' collecting the last encoding="..."
            let mut j = idx + 5;
            let mut found: Option<String> = None;
            while j < head.len() && head[j] != b'>' {
                if j + 9 <= head.len() && &head[j..j + 9] == b"encoding=" {
                    let mut k = j + 9;
                    if k < head.len() && (head[k] == b'"' || head[k] == b'\'') {
                        let q = head[k];
                        k += 1;
                        let start = k;
                        while k < head.len()
                            && (head[k].is_ascii_alphanumeric()
                                || matches!(head[k], b'.' | b'_' | b'-'))
                        {
                            k += 1;
                        }
                        if k > start && k < head.len() && head[k] == q {
                            found = Some(String::from_utf8_lossy(&head[start..k]).to_string());
                            j = k + 1;
                            continue;
                        }
                    }
                }
                j += 1;
            }
            if let Some(f) = found {
                return Some(f);
            }
            return None;
        }
        idx += 1;
    }
    None
}

fn decode_utf16(data: &[u8], le: bool) -> Option<String> {
    if data.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = data
        .chunks(2)
        .map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if (0xd800..0xdc00).contains(&u) {
            if i + 1 >= units.len() {
                return None;
            }
            let lo = units[i + 1];
            if !(0xdc00..0xe000).contains(&lo) {
                return None;
            }
            let cp = 0x10000 + (((u as u32) - 0xd800) << 10) + ((lo as u32) - 0xdc00);
            out.push(char::from_u32(cp)?);
            i += 2;
            continue;
        } else if (0xdc00..0xe000).contains(&u) {
            return None;
        }
        out.push(char::from_u32(u as u32)?);
        i += 1;
    }
    Some(out)
}

fn decode_utf32(data: &[u8], le: bool) -> Option<String> {
    if data.len() % 4 != 0 {
        return None;
    }
    let mut out = String::new();
    for c in data.chunks(4) {
        let v = if le {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        };
        out.push(char::from_u32(v)?);
    }
    Some(out)
}

fn cp1252_char(b: u8) -> Option<char> {
    let table: [Option<char>; 32] = [
        Some('\u{20ac}'),
        None,
        Some('\u{201a}'),
        Some('\u{0192}'),
        Some('\u{201e}'),
        Some('\u{2026}'),
        Some('\u{2020}'),
        Some('\u{2021}'),
        Some('\u{02c6}'),
        Some('\u{2030}'),
        Some('\u{0160}'),
        Some('\u{2039}'),
        Some('\u{0152}'),
        None,
        Some('\u{017d}'),
        None,
        None,
        Some('\u{2018}'),
        Some('\u{2019}'),
        Some('\u{201c}'),
        Some('\u{201d}'),
        Some('\u{2022}'),
        Some('\u{2013}'),
        Some('\u{2014}'),
        Some('\u{02dc}'),
        Some('\u{2122}'),
        Some('\u{0161}'),
        Some('\u{203a}'),
        Some('\u{0153}'),
        None,
        Some('\u{017e}'),
        Some('\u{0178}'),
    ];
    if (0x80..0xa0).contains(&b) {
        table[(b - 0x80) as usize]
    } else {
        Some(b as char)
    }
}

fn decode_with(payload: &[u8], enc: &str) -> Option<String> {
    let name: String = enc
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != '-' && *c != '_' && *c != ' ')
        .collect();
    match name.as_str() {
        "utf8" | "u8" | "utf" | "cp65001" => {
            std::str::from_utf8(payload).ok().map(|s| s.to_string())
        }
        "utf8sig" => {
            let data = if payload.starts_with(&[0xef, 0xbb, 0xbf]) {
                &payload[3..]
            } else {
                payload
            };
            std::str::from_utf8(data).ok().map(|s| s.to_string())
        }
        "ascii" | "usascii" | "646" => {
            if payload.iter().all(|b| *b < 0x80) {
                Some(payload.iter().map(|b| *b as char).collect())
            } else {
                None
            }
        }
        "latin1" | "latin" | "l1" | "iso88591" | "iso8859" | "8859" | "cp819" | "iso88591987" => {
            Some(payload.iter().map(|b| *b as char).collect())
        }
        "cp1252" | "windows1252" | "1252" => {
            let mut out = String::new();
            for b in payload {
                out.push(cp1252_char(*b)?);
            }
            Some(out)
        }
        "utf16" | "u16" => {
            if payload.starts_with(&[0xff, 0xfe]) {
                decode_utf16(&payload[2..], true)
            } else if payload.starts_with(&[0xfe, 0xff]) {
                decode_utf16(&payload[2..], false)
            } else {
                decode_utf16(payload, true)
            }
        }
        "utf16le" => decode_utf16(payload, true),
        "utf16be" => decode_utf16(payload, false),
        "utf32" => {
            if payload.starts_with(&[0xff, 0xfe, 0x00, 0x00]) {
                decode_utf32(&payload[4..], true)
            } else if payload.starts_with(&[0x00, 0x00, 0xfe, 0xff]) {
                decode_utf32(&payload[4..], false)
            } else {
                decode_utf32(payload, true)
            }
        }
        "utf32le" => decode_utf32(payload, true),
        "utf32be" => decode_utf32(payload, false),
        _ => None,
    }
}

fn parse_xml_bytes(payload: &[u8], file_name: &JsonValue, display_path: &str) -> Outcome {
    let display = if !display_path.is_empty() {
        display_path.to_string()
    } else if file_name.truthy() {
        py_str(file_name)
    } else {
        "<bytes>".to_string()
    };
    if payload
        .iter()
        .all(|b| matches!(*b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
    {
        return Outcome::blank(&display, NO_TESTSUITE, "");
    }
    if payload.len() > MAX_XML_CHARS {
        return Outcome::blank(&display, BAD_XML, OVERSIZE);
    }
    let mut encoding = "utf-8".to_string();
    let head_len = payload.len().min(256);
    if let Some(enc) = sniff_encoding(&payload[..head_len]) {
        encoding = enc;
    }
    match decode_with(payload, &encoding) {
        Some(text) => parse_xml_text(&text, file_name, &display),
        None => Outcome::blank(&display, BAD_ENCODING, ""),
    }
}

fn outcome_totals(outcome: &Outcome) -> Vec<(String, i64)> {
    let mut totals: Vec<(String, i64)> =
        COUNT_FIELDS.iter().map(|f| (f.to_string(), 0i64)).collect();
    for suite in outcome.suites.iter() {
        for (name, val) in totals.iter_mut() {
            *val += match name.as_str() {
                "tests" => suite.tests,
                "failures" => suite.failures,
                "errors" => suite.errors,
                _ => suite.skipped,
            };
        }
    }
    totals
}

// ------------------------------------------------------------------ judge
#[derive(Clone)]
struct FlakyRules {
    min_fail_rate: JsonValue,
    max_fail_rate: JsonValue,
    min_transitions: JsonValue,
    min_runs_for_flaky: JsonValue,
    fallback_label: JsonValue,
}

impl FlakyRules {
    fn new() -> FlakyRules {
        FlakyRules {
            min_fail_rate: JsonValue::str("0.05"),
            max_fail_rate: JsonValue::str("0.95"),
            min_transitions: JsonValue::Int(3),
            min_runs_for_flaky: JsonValue::Int(2),
            fallback_label: JsonValue::str("watch"),
        }
    }
    fn apply(&mut self, overrides: Option<&JsonValue>) {
        if let Some(JsonValue::Object(pairs)) = overrides {
            for (k, v) in pairs.iter() {
                match k.as_str() {
                    "min_fail_rate" => self.min_fail_rate = v.clone(),
                    "max_fail_rate" => self.max_fail_rate = v.clone(),
                    "min_transitions" => self.min_transitions = v.clone(),
                    "min_runs_for_flaky" => self.min_runs_for_flaky = v.clone(),
                    "fallback_label" => self.fallback_label = v.clone(),
                    _ => {}
                }
            }
        }
    }
}

#[derive(Clone)]
struct SlowRules {
    slow_ms: JsonValue,
    regression_ratio: JsonValue,
    regression_delta_ms: JsonValue,
    p50: JsonValue,
    p95: JsonValue,
}

impl SlowRules {
    fn new() -> SlowRules {
        SlowRules {
            slow_ms: JsonValue::Int(1000),
            regression_ratio: JsonValue::str("1.2"),
            regression_delta_ms: JsonValue::Int(200),
            p50: JsonValue::str("0.50"),
            p95: JsonValue::str("0.95"),
        }
    }
    fn apply(&mut self, overrides: Option<&JsonValue>) {
        if let Some(JsonValue::Object(pairs)) = overrides {
            for (k, v) in pairs.iter() {
                match k.as_str() {
                    "slow_ms" => self.slow_ms = v.clone(),
                    "regression_ratio" => self.regression_ratio = v.clone(),
                    "regression_delta_ms" => self.regression_delta_ms = v.clone(),
                    "p50" => self.p50 = v.clone(),
                    "p95" => self.p95 = v.clone(),
                    _ => {}
                }
            }
        }
    }
}

#[derive(Clone)]
#[allow(dead_code)]
struct FlakyProfile {
    label: String,
    counted_runs: i64,
    passes: i64,
    fails: i64,
    fail_rate: Option<Frac>,
    transitions: i64,
    flaky_score: Frac,
    fail_rate_text: Option<String>,
    flaky_score_text: Option<String>,
    case_id: JsonValue,
    name: JsonValue,
}

#[derive(Clone)]
#[allow(dead_code)]
struct SlowProfile {
    case_id: JsonValue,
    suite_name: JsonValue,
    classname: JsonValue,
    name: JsonValue,
    time_ms: Option<JsonValue>,
    p50: Option<Frac>,
    p95: Option<Frac>,
    base_p50: Option<Frac>,
    curr_p50: Option<Frac>,
    regression: Option<bool>,
    note: String,
    label: String,
    samples: i64,
    base_samples: i64,
    curr_samples: i64,
    p50_text: Option<String>,
    p95_text: Option<String>,
    regression_text: String,
}

fn is_counted(status: &str) -> bool {
    status == STATUS_PASS || status == STATUS_FAIL
}

fn validate_status(status: &JsonValue) -> Result<(), OrganError> {
    match status {
        JsonValue::Str(s) if STATUSES.contains(&s.as_str()) => Ok(()),
        _ => Err(OrganError::value_error(format!(
            "unknown status: {}",
            status.py_repr()
        ))),
    }
}

fn classify_flaky(
    history: &[(JsonValue, String)],
    rules: &FlakyRules,
) -> Result<FlakyProfile, OrganError> {
    let statuses: Vec<&str> = history.iter().map(|(_, s)| s.as_str()).collect();
    let counted: Vec<&str> = statuses.iter().copied().filter(|s| is_counted(s)).collect();
    let counted_runs = counted.len() as i64;
    let passes = counted.iter().filter(|s| **s == STATUS_PASS).count() as i64;
    let fails = counted.iter().filter(|s| **s == STATUS_FAIL).count() as i64;
    let mut transitions = 0i64;
    for w in counted.windows(2) {
        if w[0] != w[1] {
            transitions += 1;
        }
    }
    let fail_rate = mean_fraction(fails, counted_runs);
    let flaky_score = if counted_runs > 1 {
        Frac::new(transitions as i128, (counted_runs - 1) as i128)
    } else {
        Frac::zero()
    };
    let min_rate = as_fraction(&rules.min_fail_rate)?;
    let max_rate = as_fraction(&rules.max_fail_rate)?;
    let min_transitions = py_int(&rules.min_transitions)?;
    let min_runs = py_int(&rules.min_runs_for_flaky)?;
    let fallback = py_str(&rules.fallback_label);
    let label: String = if (statuses.len() as i64) < min_runs || counted_runs == 0 {
        fallback
    } else {
        let fr = match fail_rate {
            Some(v) => v,
            None => Frac::zero(),
        };
        if fr.n == fr.d {
            LABEL_BROKEN.to_string()
        } else if fr.is_zero() {
            LABEL_STABLE.to_string()
        } else if fr >= min_rate && fr <= max_rate && transitions >= min_transitions {
            LABEL_FLAKY.to_string()
        } else {
            fallback
        }
    };
    Ok(FlakyProfile {
        label,
        counted_runs,
        passes,
        fails,
        fail_rate,
        transitions,
        flaky_score,
        fail_rate_text: render_exact(fail_rate),
        flaky_score_text: render_exact(Some(flaky_score)),
        case_id: JsonValue::Null,
        name: JsonValue::Null,
    })
}

fn label_counts(profiles: &[FlakyProfile]) -> Vec<(String, i64)> {
    let mut counts: Vec<(String, i64)> = Vec::new();
    for profile in profiles {
        inc(&mut counts, &profile.label);
    }
    counts
}

fn samples(timings: &[JsonValue]) -> Result<Vec<i64>, OrganError> {
    let mut out = Vec::new();
    for v in timings {
        if !v.is_null() {
            out.push(py_int(v)?);
        }
    }
    Ok(out)
}

fn percentile(values: &[i64], p: &JsonValue) -> Result<Option<Frac>, OrganError> {
    let mut ordered = values.to_vec();
    ordered.sort();
    let n = ordered.len();
    if n == 0 {
        return Ok(None);
    }
    if n == 1 {
        return Ok(Some(Frac::int(ordered[0] as i128)));
    }
    let index = Frac::int((n - 1) as i128).mul(as_fraction(p)?);
    let lo = index.floor_i();
    let hi = index.ceil_i();
    if lo == hi {
        return Ok(Some(Frac::int(ordered[lo as usize] as i128)));
    }
    let frac = index.sub(Frac::int(lo));
    let flo = Frac::int(ordered[lo as usize] as i128);
    let fhi = Frac::int(ordered[hi as usize] as i128);
    Ok(Some(flo.add(fhi.sub(flo).mul(frac))))
}

fn p50(timings: &[JsonValue], rules: &SlowRules) -> Result<Option<Frac>, OrganError> {
    percentile(&samples(timings)?, &rules.p50)
}

fn p95(timings: &[JsonValue], rules: &SlowRules) -> Result<Option<Frac>, OrganError> {
    percentile(&samples(timings)?, &rules.p95)
}

fn regression(
    base_p50: Option<Frac>,
    curr_p50: Option<Frac>,
    rules: &SlowRules,
) -> Result<(Option<bool>, String), OrganError> {
    let ratio = as_fraction(&rules.regression_ratio)?;
    let delta = py_int(&rules.regression_delta_ms)?;
    if base_p50.is_none() || curr_p50.is_none() {
        return Ok((None, NOTE_MISSING_WINDOW.to_string()));
    }
    let base = base_p50.unwrap();
    let curr = curr_p50.unwrap();
    if base.is_zero() {
        return Ok((None, NOTE_UNDEFINED_BASE.to_string()));
    }
    let actual_ratio = curr.div(base);
    let actual_delta = curr.sub(base);
    let ratio_ok = actual_ratio >= ratio;
    let delta_ok = actual_delta >= Frac::int(delta as i128);
    let hit = ratio_ok && delta_ok;
    let note = format!(
        "ratio={}({}) delta={}ms({})",
        render_exact(Some(actual_ratio)).unwrap_or_default(),
        if ratio_ok { ">=" } else { "<" },
        render_exact(Some(actual_delta)).unwrap_or_default(),
        if delta_ok { ">=" } else { "<" }
    );
    Ok((Some(hit), note))
}

fn sample_label(total_samples: i64, base_samples: i64, curr_samples: i64) -> String {
    if total_samples == 0 {
        return LABEL_INSUFFICIENT_HISTORY.to_string();
    }
    if total_samples <= 1 {
        return LABEL_SINGLE_SAMPLE.to_string();
    }
    if base_samples == 0 || curr_samples == 0 {
        return LABEL_INSUFFICIENT_HISTORY.to_string();
    }
    String::new()
}

fn is_slow(time_ms: Option<&JsonValue>, rules: &SlowRules) -> Result<bool, OrganError> {
    match time_ms {
        None => Ok(false),
        Some(v) if v.is_null() => Ok(false),
        Some(v) => Ok(py_int(v)? >= py_int(&rules.slow_ms)?),
    }
}

fn regression_text(value: Option<bool>) -> String {
    match value {
        None => "?".to_string(),
        Some(true) => "yes".to_string(),
        Some(false) => "no".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn profile_case(
    case_id: JsonValue,
    suite_name: JsonValue,
    classname: JsonValue,
    name: JsonValue,
    time_ms: Option<JsonValue>,
    timings: &[JsonValue],
    split: Option<&JsonValue>,
    rules: &SlowRules,
) -> Result<SlowProfile, OrganError> {
    let window: Vec<JsonValue> = timings.to_vec();
    let split_ok = match split {
        Some(JsonValue::Int(i)) => *i > 0 && *i < window.len() as i64,
        _ => false,
    };
    let (base_timings, curr_timings, has_window): (Vec<JsonValue>, Vec<JsonValue>, bool) =
        if split_ok {
            let s = match split {
                Some(JsonValue::Int(i)) => *i as usize,
                _ => 0,
            };
            (window[..s].to_vec(), window[s..].to_vec(), true)
        } else {
            (Vec::new(), Vec::new(), false)
        };
    let base_p50 = if has_window {
        p50(&base_timings, rules)?
    } else {
        None
    };
    let curr_p50 = if has_window {
        p50(&curr_timings, rules)?
    } else {
        None
    };
    let (hit, note) = regression(base_p50, curr_p50, rules)?;
    let total = samples(&window)?.len() as i64;
    let base_count = samples(&base_timings)?.len() as i64;
    let curr_count = samples(&curr_timings)?.len() as i64;
    let p50w = p50(&window, rules)?;
    let p95w = p95(&window, rules)?;
    Ok(SlowProfile {
        case_id,
        suite_name,
        classname,
        name,
        time_ms,
        p50: p50w,
        p95: p95w,
        base_p50,
        curr_p50,
        regression: hit,
        note,
        label: sample_label(total, base_count, curr_count),
        samples: total,
        base_samples: base_count,
        curr_samples: curr_count,
        p50_text: render_exact(p50w),
        p95_text: render_exact(p95w),
        regression_text: regression_text(hit),
    })
}

fn classify_status_pair(before: Option<&JsonValue>, after: Option<&JsonValue>) -> &'static str {
    let b = before.and_then(|v| v.as_str());
    let a = after.and_then(|v| v.as_str());
    if a == Some(STATUS_FAIL) && b != Some(STATUS_FAIL) {
        return NEW_FAILURES;
    }
    if b == Some(STATUS_FAIL) && a == Some(STATUS_PASS) {
        return FIXED;
    }
    if b == Some(STATUS_FAIL) && a == Some(STATUS_FAIL) {
        return STILL_FAILING;
    }
    UNCHANGED
}

fn classify_rows(rows: &[JsonValue]) -> Vec<(String, JsonValue)> {
    rows.iter()
        .map(|row| {
            (
                classify_status_pair(row.get("status_before"), row.get("status_after")).to_string(),
                row.clone(),
            )
        })
        .collect()
}

fn diff_counts(classified: &[(String, JsonValue)]) -> Vec<(String, i64)> {
    let mut result: Vec<(String, i64)> = CLASS_ORDER.iter().map(|k| (k.to_string(), 0)).collect();
    for (kind, _) in classified.iter() {
        if let Some(e) = result.iter_mut().find(|(k, _)| k == kind) {
            e.1 += 1;
        }
    }
    result
}

// ------------------------------------------------------------------ facts (row-set queries)
fn arr<'a>(facts: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    match facts.get(key) {
        Some(JsonValue::Array(items)) => items.as_slice(),
        _ => &[],
    }
}

fn int_field(v: &JsonValue, key: &str) -> Result<i64, OrganError> {
    py_int(v.get(key).unwrap_or(&JsonValue::Null))
}

fn push_group(groups: &mut Vec<(String, Vec<JsonValue>)>, key: &str, item: JsonValue) {
    if let Some(e) = groups.iter_mut().find(|(k, _)| k == key) {
        e.1.push(item);
    } else {
        groups.push((key.to_string(), vec![item]));
    }
}

fn take_group(groups: &mut Vec<(String, Vec<JsonValue>)>, key: &str) -> Vec<JsonValue> {
    match groups.iter().position(|(k, _)| k == key) {
        Some(idx) => groups.remove(idx).1,
        None => Vec::new(),
    }
}

fn fail_first_rank(fail_count: i64) -> u8 {
    if fail_count > 0 {
        0
    } else {
        1
    }
}

fn order_cases(mut cases: Vec<JsonValue>) -> Vec<JsonValue> {
    cases.sort_by(|a, b| {
        let fa = fail_first_rank(
            if a.get("status").and_then(|s| s.as_str()) == Some(STATUS_FAIL) {
                1
            } else {
                0
            },
        );
        let fb = fail_first_rank(
            if b.get("status").and_then(|s| s.as_str()) == Some(STATUS_FAIL) {
                1
            } else {
                0
            },
        );
        fa.cmp(&fb).then_with(|| {
            py_key_cmp(
                a.get("name").unwrap_or(&JsonValue::Null),
                b.get("name").unwrap_or(&JsonValue::Null),
            )
        })
    });
    cases
}

fn run_cases(facts: &JsonValue, run_id: i64) -> Result<Vec<JsonValue>, OrganError> {
    let mut by_id: Vec<(i64, JsonValue)> = Vec::new();
    for case in arr(facts, "cases") {
        let cid = int_field(case, "case_id")?;
        by_id.push((cid, case.clone()));
    }
    let mut rows: Vec<JsonValue> = Vec::new();
    for occurrence in arr(facts, "occurrences") {
        let orun = int_field(occurrence, "run_id")?;
        if orun != run_id {
            continue;
        }
        let ocid = int_field(occurrence, "case_id")?;
        let case = match by_id.iter().find(|(id, _)| *id == ocid) {
            Some((_, c)) => c.clone(),
            None => continue,
        };
        let mut row = case;
        row.set(
            "status",
            occurrence
                .get("status")
                .cloned()
                .unwrap_or_else(|| JsonValue::str("missing")),
        );
        row.set(
            "time_ms",
            occurrence
                .get("time_ms")
                .cloned()
                .unwrap_or(JsonValue::Null),
        );
        row.set(
            "failure_type",
            occurrence
                .get("failure_type")
                .cloned()
                .unwrap_or_else(|| JsonValue::str("")),
        );
        row.set(
            "failure_message",
            occurrence
                .get("failure_message")
                .cloned()
                .unwrap_or_else(|| JsonValue::str("")),
        );
        row.set(
            "stack_first_line",
            occurrence
                .get("stack_first_line")
                .cloned()
                .unwrap_or_else(|| JsonValue::str("")),
        );
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        let ka = (
            a.get("suite_name").unwrap_or(&JsonValue::Null),
            a.get("classname").unwrap_or(&JsonValue::Null),
            a.get("name").unwrap_or(&JsonValue::Null),
        );
        let kb = (
            b.get("suite_name").unwrap_or(&JsonValue::Null),
            b.get("classname").unwrap_or(&JsonValue::Null),
            b.get("name").unwrap_or(&JsonValue::Null),
        );
        py_key_cmp(ka.0, kb.0)
            .then_with(|| py_key_cmp(ka.1, kb.1))
            .then_with(|| py_key_cmp(ka.2, kb.2))
    });
    Ok(rows)
}

fn tree_rows(facts: &JsonValue, run_id: i64) -> Result<Vec<JsonValue>, OrganError> {
    let mut pending: Vec<(String, Vec<JsonValue>)> = Vec::new();
    for case in run_cases(facts, run_id)? {
        let sn = py_str(case.get("suite_name").unwrap_or(&JsonValue::Null));
        push_group(&mut pending, &sn, case);
    }
    let mut suite_rows: Vec<JsonValue> = Vec::new();
    for suite in arr(facts, "suites") {
        if int_field(suite, "run_id")? == run_id {
            suite_rows.push(suite.clone());
        }
    }
    suite_rows.sort_by(|a, b| {
        py_key_cmp(
            a.get("suite_id").unwrap_or(&JsonValue::Null),
            b.get("suite_id").unwrap_or(&JsonValue::Null),
        )
    });
    let mut suites: Vec<JsonValue> = Vec::new();
    for row in suite_rows {
        let name = py_str(row.get("name").unwrap_or(&JsonValue::Null));
        let suite_cases = take_group(&mut pending, &name);
        let mut buckets: Vec<(String, Vec<JsonValue>)> = Vec::new();
        for case in suite_cases {
            let cn = py_str(case.get("classname").unwrap_or(&JsonValue::Null));
            push_group(&mut buckets, &cn, case);
        }
        buckets.sort_by(|a, b| {
            let fa =
                a.1.iter()
                    .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some(STATUS_FAIL))
                    .count() as i64;
            let fb =
                b.1.iter()
                    .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some(STATUS_FAIL))
                    .count() as i64;
            fail_first_rank(fa)
                .cmp(&fail_first_rank(fb))
                .then_with(|| a.0.cmp(&b.0))
        });
        let mut ordered: Vec<JsonValue> = Vec::new();
        for (_n, group) in buckets.into_iter() {
            ordered.extend(order_cases(group));
        }
        let mut srow = row;
        srow.set("cases", JsonValue::arr(ordered));
        suites.push(srow);
    }
    let mut leftover_names: Vec<String> = pending.iter().map(|(n, _)| n.clone()).collect();
    leftover_names.sort();
    for name in leftover_names {
        let group = order_cases(take_group(&mut pending, &name));
        let cases_len = group.len() as i64;
        let srow = JsonValue::obj(vec![
            ("suite_id", JsonValue::Int(-1)),
            ("run_id", JsonValue::Int(run_id)),
            ("name", JsonValue::str(name)),
            ("source_path", JsonValue::str("")),
            ("time_ms", JsonValue::Null),
            ("tests", JsonValue::Int(cases_len)),
            ("failures", JsonValue::Int(0)),
            ("errors", JsonValue::Int(0)),
            ("skipped", JsonValue::Int(0)),
            ("cases", JsonValue::arr(group)),
        ]);
        suites.push(srow);
    }
    for suite in suites.iter_mut() {
        let fc = match suite.get("cases").and_then(|c| c.as_array()) {
            Some(cs) => cs
                .iter()
                .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some(STATUS_FAIL))
                .count() as i64,
            None => 0,
        };
        suite.set("fail_count", JsonValue::Int(fc));
    }
    suites.sort_by(|a, b| {
        let fa = a.get("fail_count").and_then(|v| v.as_i64()).unwrap_or(0);
        let fb = b.get("fail_count").and_then(|v| v.as_i64()).unwrap_or(0);
        fail_first_rank(fa).cmp(&fail_first_rank(fb)).then_with(|| {
            py_key_cmp(
                a.get("suite_id").unwrap_or(&JsonValue::Null),
                b.get("suite_id").unwrap_or(&JsonValue::Null),
            )
        })
    });
    Ok(suites)
}

fn window_runs(facts: &JsonValue, run_id: i64, window: i64) -> Result<Vec<JsonValue>, OrganError> {
    let mut rows: Vec<JsonValue> = Vec::new();
    for run in arr(facts, "runs") {
        let rid = int_field(run, "run_id")?;
        if rid <= run_id {
            rows.push(run.clone());
        }
    }
    rows.sort_by(|a, b| {
        py_key_cmp(
            a.get("run_id").unwrap_or(&JsonValue::Null),
            b.get("run_id").unwrap_or(&JsonValue::Null),
        )
    });
    let w = if window < 0 { 0 } else { window as usize };
    if rows.len() > w {
        let start = rows.len() - w;
        Ok(rows[start..].to_vec())
    } else {
        Ok(rows)
    }
}

fn previous_run(facts: &JsonValue, run_id: i64) -> Result<Option<JsonValue>, OrganError> {
    let mut rows: Vec<JsonValue> = Vec::new();
    for run in arr(facts, "runs") {
        let rid = int_field(run, "run_id")?;
        if rid < run_id {
            rows.push(run.clone());
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by(|a, b| {
        py_key_cmp(
            a.get("run_id").unwrap_or(&JsonValue::Null),
            b.get("run_id").unwrap_or(&JsonValue::Null),
        )
    });
    Ok(rows.pop())
}

fn case_profiles(
    facts: &JsonValue,
    run_id: i64,
    window: i64,
    rules: &FlakyRules,
) -> Result<Vec<(i64, FlakyProfile)>, OrganError> {
    let cols = window_runs(facts, run_id, window)?;
    let mut column_ids: Vec<i64> = Vec::new();
    for run in cols.iter() {
        column_ids.push(int_field(run, "run_id")?);
    }
    let mut occs: Vec<(i64, i64, String)> = Vec::new();
    for occ in arr(facts, "occurrences") {
        let cid = int_field(occ, "case_id")?;
        let rid = int_field(occ, "run_id")?;
        let status = py_str(occ.get("status").unwrap_or(&JsonValue::Null));
        occs.push((cid, rid, status));
    }
    occs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut histories: Vec<(i64, Vec<(JsonValue, String)>)> = Vec::new();
    for (cid, rid, status) in occs {
        if !column_ids.contains(&rid) {
            continue;
        }
        if let Some(e) = histories.iter_mut().find(|(id, _)| *id == cid) {
            e.1.push((JsonValue::Int(rid), status));
        } else {
            histories.push((cid, vec![(JsonValue::Int(rid), status)]));
        }
    }
    let mut out: Vec<(i64, FlakyProfile)> = Vec::new();
    for (cid, seq) in histories {
        let profile = classify_flaky(&seq, rules)?;
        out.push((cid, profile));
    }
    Ok(out)
}

fn matrix_rows(
    facts: &JsonValue,
    run_id: i64,
    window: i64,
    rules: &FlakyRules,
) -> Result<usize, OrganError> {
    let cols = window_runs(facts, run_id, window)?;
    let mut column_ids: Vec<i64> = Vec::new();
    for run in cols.iter() {
        column_ids.push(int_field(run, "run_id")?);
    }
    let profiles = case_profiles(facts, run_id, window, rules)?;
    for occ in arr(facts, "occurrences") {
        let rid = int_field(occ, "run_id")?;
        if column_ids.contains(&rid) {
            let _cid = int_field(occ, "case_id")?;
        }
    }
    let mut rows: Vec<(Frac, String, String, String)> = Vec::new();
    for case in arr(facts, "cases") {
        let cid = int_field(case, "case_id")?;
        let score = profiles
            .iter()
            .find(|(id, _)| *id == cid)
            .map(|(_, p)| p.flaky_score)
            .unwrap_or_else(Frac::zero);
        rows.push((
            score,
            py_str(case.get("suite_name").unwrap_or(&JsonValue::Null)),
            py_str(case.get("classname").unwrap_or(&JsonValue::Null)),
            py_str(case.get("name").unwrap_or(&JsonValue::Null)),
        ));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    Ok(rows.len())
}

fn slow_profiles(
    facts: &JsonValue,
    run_id: i64,
    window: i64,
    rules: &SlowRules,
) -> Result<Vec<(i64, SlowProfile)>, OrganError> {
    let cols = window_runs(facts, run_id, window)?;
    let mut column_ids: Vec<i64> = Vec::new();
    for run in cols.iter() {
        column_ids.push(int_field(run, "run_id")?);
    }
    let split = (column_ids.len() / 2) as i64;
    let mut timings: Vec<(i64, Vec<(i64, JsonValue)>)> = Vec::new();
    let mut current: Vec<(i64, JsonValue)> = Vec::new();
    for occ in arr(facts, "occurrences") {
        let cid = int_field(occ, "case_id")?;
        let rid = int_field(occ, "run_id")?;
        let tmv = occ.get("time_ms").cloned().unwrap_or(JsonValue::Null);
        if column_ids.contains(&rid) {
            if let Some(e) = timings.iter_mut().find(|(id, _)| *id == cid) {
                if let Some(kv) = e.1.iter_mut().find(|(r, _)| *r == rid) {
                    kv.1 = tmv.clone();
                } else {
                    e.1.push((rid, tmv.clone()));
                }
            } else {
                timings.push((cid, vec![(rid, tmv.clone())]));
            }
        }
        if rid == run_id {
            if let Some(e) = current.iter_mut().find(|(id, _)| *id == cid) {
                e.1 = tmv;
            } else {
                current.push((cid, tmv));
            }
        }
    }
    let mut out: Vec<(i64, SlowProfile)> = Vec::new();
    for case in arr(facts, "cases") {
        let cid = int_field(case, "case_id")?;
        let mut tlist: Vec<JsonValue> = Vec::new();
        for col in column_ids.iter() {
            let v = timings
                .iter()
                .find(|(id, _)| *id == cid)
                .and_then(|(_, m)| m.iter().find(|(r, _)| r == col))
                .map(|(_, v)| v.clone())
                .unwrap_or(JsonValue::Null);
            tlist.push(v);
        }
        let curr = current
            .iter()
            .find(|(id, _)| *id == cid)
            .map(|(_, v)| v.clone());
        let prof = profile_case(
            JsonValue::Int(cid),
            case.get("suite_name").cloned().unwrap_or(JsonValue::Null),
            case.get("classname").cloned().unwrap_or(JsonValue::Null),
            case.get("name").cloned().unwrap_or(JsonValue::Null),
            curr,
            &tlist,
            Some(&JsonValue::Int(split)),
            rules,
        )?;
        out.push((cid, prof));
    }
    Ok(out)
}

struct SlowRow {
    row: JsonValue,
    profile: Option<SlowProfile>,
}

fn slow_rows(
    facts: &JsonValue,
    run_id: i64,
    window: i64,
    rules: &SlowRules,
) -> Result<Vec<SlowRow>, OrganError> {
    let profiles = slow_profiles(facts, run_id, window, rules)?;
    let mut rows: Vec<SlowRow> = Vec::new();
    for case in run_cases(facts, run_id)? {
        let t = case.get("time_ms").cloned().unwrap_or(JsonValue::Null);
        if t.is_null() {
            continue;
        }
        let cid = int_field(&case, "case_id")?;
        let prof = profiles
            .iter()
            .find(|(id, _)| *id == cid)
            .map(|(_, p)| p.clone());
        rows.push(SlowRow {
            row: case,
            profile: prof,
        });
    }
    let mut keyed: Vec<(i64, SlowRow)> = Vec::new();
    for r in rows {
        let t = int_field(&r.row, "time_ms")?;
        keyed.push((t, r));
    }
    keyed.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| {
                py_key_cmp(
                    a.1.row.get("suite_name").unwrap_or(&JsonValue::Null),
                    b.1.row.get("suite_name").unwrap_or(&JsonValue::Null),
                )
            })
            .then_with(|| {
                py_key_cmp(
                    a.1.row.get("classname").unwrap_or(&JsonValue::Null),
                    b.1.row.get("classname").unwrap_or(&JsonValue::Null),
                )
            })
            .then_with(|| {
                py_key_cmp(
                    a.1.row.get("name").unwrap_or(&JsonValue::Null),
                    b.1.row.get("name").unwrap_or(&JsonValue::Null),
                )
            })
    });
    Ok(keyed.into_iter().map(|(_, r)| r).collect())
}

fn diff_rows(
    facts: &JsonValue,
    run_before: i64,
    run_after: i64,
) -> Result<Vec<JsonValue>, OrganError> {
    let mut before: Vec<(i64, JsonValue)> = Vec::new();
    let mut after: Vec<(i64, JsonValue)> = Vec::new();
    for occ in arr(facts, "occurrences") {
        let rid = int_field(occ, "run_id")?;
        let status = occ.get("status").cloned().unwrap_or(JsonValue::Null);
        if rid == run_before {
            let cid = int_field(occ, "case_id")?;
            if let Some(e) = before.iter_mut().find(|(id, _)| *id == cid) {
                e.1 = status.clone();
            } else {
                before.push((cid, status.clone()));
            }
        }
        if rid == run_after {
            let cid = int_field(occ, "case_id")?;
            if let Some(e) = after.iter_mut().find(|(id, _)| *id == cid) {
                e.1 = status.clone();
            } else {
                after.push((cid, status.clone()));
            }
        }
    }
    let mut cases: Vec<JsonValue> = arr(facts, "cases").to_vec();
    cases.sort_by(|a, b| {
        let ka = (
            a.get("suite_name").unwrap_or(&JsonValue::Null),
            a.get("classname").unwrap_or(&JsonValue::Null),
            a.get("name").unwrap_or(&JsonValue::Null),
        );
        let kb = (
            b.get("suite_name").unwrap_or(&JsonValue::Null),
            b.get("classname").unwrap_or(&JsonValue::Null),
            b.get("name").unwrap_or(&JsonValue::Null),
        );
        py_key_cmp(ka.0, kb.0)
            .then_with(|| py_key_cmp(ka.1, kb.1))
            .then_with(|| py_key_cmp(ka.2, kb.2))
    });
    let mut rows: Vec<JsonValue> = Vec::new();
    for case in cases {
        let cid = int_field(&case, "case_id")?;
        let b = before
            .iter()
            .find(|(id, _)| *id == cid)
            .map(|(_, v)| v.clone());
        let a = after
            .iter()
            .find(|(id, _)| *id == cid)
            .map(|(_, v)| v.clone());
        if b.is_none() && a.is_none() {
            continue;
        }
        rows.push(JsonValue::obj(vec![
            ("case_id", JsonValue::Int(cid)),
            (
                "suite_name",
                case.get("suite_name").cloned().unwrap_or(JsonValue::Null),
            ),
            (
                "classname",
                case.get("classname").cloned().unwrap_or(JsonValue::Null),
            ),
            ("name", case.get("name").cloned().unwrap_or(JsonValue::Null)),
            ("status_before", b.unwrap_or(JsonValue::Null)),
            ("status_after", a.unwrap_or(JsonValue::Null)),
        ]));
    }
    Ok(rows)
}

fn summary_of(
    facts: &JsonValue,
    run_id: i64,
    window: i64,
) -> Result<Vec<(String, Option<i64>)>, OrganError> {
    let mut counts: Vec<(String, i64)> = STATUSES.iter().map(|s| (s.to_string(), 0i64)).collect();
    for occ in arr(facts, "occurrences") {
        if int_field(occ, "run_id")? == run_id {
            let status = py_str(occ.get("status").unwrap_or(&JsonValue::Null));
            inc(&mut counts, &status);
        }
    }
    let total: i64 = counts.iter().map(|(_, v)| *v).sum();
    let fail = counts
        .iter()
        .find(|(k, _)| k == STATUS_FAIL)
        .map(|(_, v)| *v)
        .unwrap_or(0);
    let skip = counts
        .iter()
        .find(|(k, _)| k == STATUS_SKIP)
        .map(|(_, v)| *v)
        .unwrap_or(0);
    let profiles = case_profiles(facts, run_id, window, &FlakyRules::new())?;
    let mut present: Vec<i64> = Vec::new();
    for occ in arr(facts, "occurrences") {
        if int_field(occ, "run_id")? == run_id {
            let cid = int_field(occ, "case_id")?;
            if !present.contains(&cid) {
                present.push(cid);
            }
        }
    }
    let flaky = present
        .iter()
        .filter(|cid| {
            profiles
                .iter()
                .find(|(id, _)| id == *cid)
                .map(|(_, p)| p.label == LABEL_FLAKY)
                .unwrap_or(false)
        })
        .count() as i64;
    let broken = present
        .iter()
        .filter(|cid| {
            profiles
                .iter()
                .find(|(id, _)| id == *cid)
                .map(|(_, p)| p.label == LABEL_BROKEN)
                .unwrap_or(false)
        })
        .count() as i64;
    let slow_rules = SlowRules::new();
    let mut slow = 0i64;
    for occ in arr(facts, "occurrences") {
        if int_field(occ, "run_id")? == run_id && is_slow(occ.get("time_ms"), &slow_rules)? {
            slow += 1;
        }
    }
    let derived: Vec<(&str, i64)> = vec![
        ("total", total),
        ("fail", fail),
        ("skip", skip),
        ("flaky", flaky),
        ("broken", broken),
        ("slow", slow),
    ];
    let mut out: Vec<(String, Option<i64>)> = Vec::new();
    for name in SUMMARY_FIELDS.iter() {
        let v = derived.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
        out.push((name.to_string(), v));
    }
    Ok(out)
}

// ------------------------------------------------------------------ store / ingest
struct Store {
    runs: Vec<(String, String, String)>,
    suites: Vec<(i64, String, String)>,
    cases: Vec<(String, String, String)>,
    occurrences: Vec<(i64, i64)>,
    next_run: i64,
    next_suite: i64,
    next_case: i64,
}

impl Store {
    fn new() -> Store {
        Store {
            runs: Vec::new(),
            suites: Vec::new(),
            cases: Vec::new(),
            occurrences: Vec::new(),
            next_run: 1,
            next_suite: 1,
            next_case: 1,
        }
    }
    fn upsert_run(&mut self, branch: &str, commit_sha: &str, ci_run_id: &str) -> i64 {
        let key = (
            branch.to_string(),
            commit_sha.to_string(),
            ci_run_id.to_string(),
        );
        if let Some(idx) = self.runs.iter().position(|k| k == &key) {
            return (idx as i64) + 1;
        }
        let id = self.next_run;
        self.next_run += 1;
        self.runs.push(key);
        id
    }
    fn upsert_suite(&mut self, run_id: i64, name: &str, source_path: &str) -> i64 {
        let key = (run_id, name.to_string(), source_path.to_string());
        if let Some(idx) = self.suites.iter().position(|k| k == &key) {
            return (idx as i64) + 1;
        }
        let id = self.next_suite;
        self.next_suite += 1;
        self.suites.push(key);
        id
    }
    fn upsert_case(&mut self, suite_name: &str, classname: &str, name: &str) -> i64 {
        let key = (
            suite_name.to_string(),
            classname.to_string(),
            name.to_string(),
        );
        if let Some(idx) = self.cases.iter().position(|k| k == &key) {
            return (idx as i64) + 1;
        }
        let id = self.next_case;
        self.next_case += 1;
        self.cases.push(key);
        id
    }
    fn upsert_occurrence(&mut self, run_id: i64, case_id: i64) {
        let key = (run_id, case_id);
        if !self.occurrences.contains(&key) {
            self.occurrences.push(key);
        }
    }
}

fn ident_str(v: &JsonValue, name: &str) -> Result<String, OrganError> {
    if v.is_null() {
        return Err(OrganError::value_error(format!(
            "{} must be a string (use '' for unknown)",
            name
        )));
    }
    Ok(py_str(v))
}

fn run_identity(
    branch: &JsonValue,
    commit_sha: &JsonValue,
    ci_run_id: &JsonValue,
) -> Result<(String, String, String), OrganError> {
    let b = ident_str(branch, "branch")?;
    let c = ident_str(commit_sha, "commit_sha")?;
    let r = ident_str(ci_run_id, "ci_run_id")?;
    if !c.is_empty() && !is_hex40(&c) {
        return Err(OrganError::value_error(format!(
            "commit_sha must be 40 lowercase hex chars or '' (got {})",
            py_repr_str(&c)
        )));
    }
    Ok((b, c, r))
}

fn case_identity(
    suite_name: &JsonValue,
    classname: &JsonValue,
    name: &JsonValue,
) -> Result<(String, String, String), OrganError> {
    let s = ident_str(suite_name, "suite_name")?;
    let c = ident_str(classname, "classname")?;
    let n = ident_str(name, "name")?;
    if n.is_empty() {
        return Err(OrganError::value_error("case name must not be empty"));
    }
    Ok((s, c, n))
}

fn aggregate_suites(suites: &[Suite]) -> Vec<Suite> {
    let mut merged: Vec<Suite> = Vec::new();
    for suite in suites.iter() {
        if let Some(idx) = merged.iter().position(|s| s.name == suite.name) {
            let t = &mut merged[idx];
            t.tests += suite.tests;
            t.failures += suite.failures;
            t.errors += suite.errors;
            t.skipped += suite.skipped;
            if let Some(tm) = suite.time_ms {
                t.time_ms = Some(t.time_ms.unwrap_or(0) + tm);
            }
            t.cases.extend(suite.cases.iter().cloned());
        } else {
            merged.push(suite.clone());
        }
    }
    merged
}

struct IngestReport {
    files: i64,
    runs: i64,
    cases: i64,
    occurrences: i64,
    skipped: i64,
    frameworks: Vec<String>,
    skipped_reasons: Vec<(String, Vec<String>)>,
    degraded_counts: Vec<(String, i64)>,
    degraded_paths: Vec<(String, Vec<String>)>,
    missing_paths: Vec<String>,
}

fn push_map_list(map: &mut Vec<(String, Vec<String>)>, key: &str, item: &str, dedupe: bool) {
    if let Some(e) = map.iter_mut().find(|(k, _)| k == key) {
        if !dedupe || !e.1.iter().any(|x| x == item) {
            e.1.push(item.to_string());
        }
    } else {
        map.push((key.to_string(), vec![item.to_string()]));
    }
}

fn push_map_count(map: &mut Vec<(String, i64)>, key: &str, n: i64) {
    if let Some(e) = map.iter_mut().find(|(k, _)| k == key) {
        e.1 += n;
    } else {
        map.push((key.to_string(), n));
    }
}

fn bytes_of(v: &JsonValue) -> Result<Vec<u8>, OrganError> {
    match v {
        JsonValue::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                let n = py_int(item)?;
                if !(0..=255).contains(&n) {
                    return Err(OrganError::value_error("bytes must be in range(0, 256)"));
                }
                out.push(n as u8);
            }
            Ok(out)
        }
        other => Err(OrganError::value_error(format!(
            "cannot convert '{}' object to bytes",
            other.type_name()
        ))),
    }
}

fn ingest(files: &[JsonValue], store: &mut Store) -> Result<IngestReport, OrganError> {
    let mut report = IngestReport {
        files: files.len() as i64,
        runs: 0,
        cases: 0,
        occurrences: 0,
        skipped: 0,
        frameworks: Vec::new(),
        skipped_reasons: Vec::new(),
        degraded_counts: Vec::new(),
        degraded_paths: Vec::new(),
        missing_paths: Vec::new(),
    };
    let mut parsed: Vec<Outcome> = Vec::new();
    let mut frameworks: Vec<String> = Vec::new();
    for item in files.iter() {
        let display = {
            let mut s = String::new();
            if let Some(x) = item.get("display_path") {
                if x.truthy() {
                    s = py_str(x);
                }
            }
            if s.is_empty() {
                if let Some(x) = item.get("file_name") {
                    if x.truthy() {
                        s = py_str(x);
                    }
                }
            }
            s
        };
        let file_name = item
            .get("file_name")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let outcome: Outcome = match item.get("xml") {
            Some(x) if !x.is_null() => parse_xml_text(&py_str(x), &file_name, &display),
            _ => match item.get("bytes") {
                Some(x) if !x.is_null() => {
                    let data = bytes_of(x)?;
                    parse_xml_bytes(&data, &file_name, &display)
                }
                _ => return Err(OrganError::value_error("每个文件必须带 xml 或 bytes")),
            },
        };
        if !outcome.reason.is_empty() {
            report.skipped += 1;
            push_map_list(
                &mut report.skipped_reasons,
                &outcome.reason,
                &display,
                false,
            );
            continue;
        }
        for (reason, count) in outcome.degraded.iter() {
            push_map_count(&mut report.degraded_counts, reason, *count);
            push_map_list(&mut report.degraded_paths, reason, &display, true);
        }
        if !frameworks.iter().any(|f| f == &outcome.framework) {
            frameworks.push(outcome.framework.clone());
        }
        parsed.push(outcome);
    }
    frameworks.sort();
    report.frameworks = frameworks;

    struct Group {
        branch: String,
        commit_sha: String,
        ci_run_id: String,
        files: Vec<Outcome>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for outcome in parsed.into_iter() {
        if let Some(g) = groups.iter_mut().find(|g| {
            g.branch == outcome.branch
                && g.commit_sha == outcome.commit_sha
                && g.ci_run_id == outcome.ci_run_id
        }) {
            g.files.push(outcome);
        } else {
            groups.push(Group {
                branch: outcome.branch.clone(),
                commit_sha: outcome.commit_sha.clone(),
                ci_run_id: outcome.ci_run_id.clone(),
                files: vec![outcome],
            });
        }
    }
    report.runs = groups.len() as i64;

    let mut case_keys: Vec<(String, String, String)> = Vec::new();
    let mut occ_keys: Vec<(String, String, String, String, String, String)> = Vec::new();
    for g in groups.iter() {
        for outcome in g.files.iter() {
            for suite in outcome.suites.iter() {
                for case in suite.cases.iter() {
                    let ck = (
                        case.suite_name.clone(),
                        case.classname.clone(),
                        case.name.clone(),
                    );
                    if !case_keys.contains(&ck) {
                        case_keys.push(ck);
                    }
                    let ok = (
                        g.branch.clone(),
                        g.commit_sha.clone(),
                        g.ci_run_id.clone(),
                        case.suite_name.clone(),
                        case.classname.clone(),
                        case.name.clone(),
                    );
                    if !occ_keys.contains(&ok) {
                        occ_keys.push(ok);
                    }
                }
            }
        }
    }
    report.cases = case_keys.len() as i64;
    report.occurrences = occ_keys.len() as i64;

    for g in groups.iter() {
        let run_id = store.upsert_run(&g.branch, &g.commit_sha, &g.ci_run_id);
        for outcome in g.files.iter() {
            for suite in aggregate_suites(&outcome.suites).iter() {
                store.upsert_suite(run_id, &suite.name, &outcome.display_path);
                for case in suite.cases.iter() {
                    let case_id = store.upsert_case(&case.suite_name, &case.classname, &case.name);
                    store.upsert_occurrence(run_id, case_id);
                }
            }
        }
    }
    Ok(report)
}

fn summary_line(report: &IngestReport) -> String {
    format!(
        "ingest: files={} runs={} cases={} occurrences={} skipped={} framework={}",
        report.files,
        report.runs,
        report.cases,
        report.occurrences,
        report.skipped,
        report.frameworks.join(",")
    )
}

// ------------------------------------------------------------------ api subject readers
fn str_or_empty(v: Option<&JsonValue>) -> String {
    match v {
        Some(x) if x.truthy() => py_str(x),
        _ => String::new(),
    }
}

fn parse_subject(subject: &JsonValue) -> Result<Outcome, OrganError> {
    let file_name_s = str_or_empty(subject.get("file_name"));
    let fn_val = JsonValue::str(file_name_s.clone());
    let display_path = match subject.get("display_path") {
        Some(x) if x.truthy() => py_str(x),
        _ => file_name_s.clone(),
    };
    if let Some(x) = subject.get("xml") {
        if !x.is_null() {
            return Ok(parse_xml_text(&py_str(x), &fn_val, &display_path));
        }
    }
    if let Some(x) = subject.get("bytes_b64") {
        if !x.is_null() {
            let data = decode_bytes_b64(x)?;
            return Ok(parse_xml_bytes(&data, &fn_val, &display_path));
        }
    }
    Err(OrganError::value_error("junit 模式需要 xml 或 bytes_b64"))
}

fn files_of(subject: &JsonValue) -> Result<Vec<JsonValue>, OrganError> {
    let files = match subject.get("files") {
        Some(JsonValue::Array(items)) if !items.is_empty() => items,
        _ => return Err(OrganError::value_error("ingest 模式需要非空 files 数组")),
    };
    let mut out: Vec<JsonValue> = Vec::new();
    for item in files.iter() {
        if item.as_object().is_none() {
            return Err(OrganError::value_error("files 的元素必须是对象"));
        }
        let mut entry = item.clone();
        let b64 = entry.get("bytes_b64").cloned();
        if let Some(v) = b64 {
            if !v.is_null() {
                let data = decode_bytes_b64(&v)?;
                entry.remove("bytes_b64");
                entry.set(
                    "bytes",
                    JsonValue::arr(data.iter().map(|b| JsonValue::Int(*b as i64)).collect()),
                );
            }
        }
        out.push(entry);
    }
    Ok(out)
}

fn store_of(subject: &JsonValue) -> Result<Store, OrganError> {
    let mut store = Store::new();
    let existing = match subject.get("existing_facts") {
        Some(v) if !v.is_null() => v.clone(),
        _ => return Ok(store),
    };
    for run in arr(&existing, "runs") {
        let branch = run
            .get("branch")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let commit = run
            .get("commit_sha")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let ci = run
            .get("ci_run_id")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let id = run_identity(&branch, &commit, &ci)?;
        store.upsert_run(&id.0, &id.1, &id.2);
    }
    for case in arr(&existing, "cases") {
        let suite_name = case.get("suite_name").cloned().unwrap_or(JsonValue::Null);
        let classname = case.get("classname").cloned().unwrap_or(JsonValue::Null);
        let name = case.get("name").cloned().unwrap_or(JsonValue::Null);
        let id = case_identity(&suite_name, &classname, &name)?;
        store.upsert_case(&id.0, &id.1, &id.2);
    }
    for occurrence in arr(&existing, "occurrences") {
        let run_id = py_int(occurrence.get("run_id").unwrap_or(&JsonValue::Null))?;
        let case_id = py_int(occurrence.get("case_id").unwrap_or(&JsonValue::Null))?;
        store.upsert_occurrence(run_id, case_id);
    }
    Ok(store)
}

fn window_of(subject: &JsonValue) -> Result<JsonValue, OrganError> {
    let w = subject.get("window").cloned().unwrap_or(JsonValue::Int(20));
    let ok = match &w {
        JsonValue::Int(i) => *i >= 1,
        JsonValue::Bool(b) => *b,
        _ => false,
    };
    if !ok {
        return Err(OrganError::value_error("window 必须是 >= 1 的整数"));
    }
    Ok(w)
}

fn flaky_profiles(subject: &JsonValue) -> Result<Vec<FlakyProfile>, OrganError> {
    let histories = match subject.get("histories") {
        Some(JsonValue::Array(items)) if !items.is_empty() => items,
        _ => return Err(OrganError::value_error("flaky 模式需要非空 histories 数组")),
    };
    let mut per_case: Vec<FlakyProfile> = Vec::new();
    for (index, item) in histories.iter().enumerate() {
        let series = match item.get("series") {
            Some(JsonValue::Array(s)) => s,
            _ => {
                return Err(OrganError::value_error(format!(
                    "histories[{}] 需要 series 数组",
                    index
                )))
            }
        };
        let mut seq: Vec<(JsonValue, String)> = Vec::new();
        for entry in series.iter() {
            let pair = match entry {
                JsonValue::Array(p) if p.len() == 2 => p,
                _ => {
                    return Err(OrganError::value_error(
                        "series 的每一项必须是 [run, status]",
                    ))
                }
            };
            let run = &pair[0];
            let status = &pair[1];
            if !matches!(run, JsonValue::Int(_) | JsonValue::Bool(_)) {
                return Err(OrganError::value_error("series 的 run 必须是整数"));
            }
            validate_status(status)?;
            let st = match status {
                JsonValue::Str(s) => s.clone(),
                _ => String::new(),
            };
            seq.push((run.clone(), st));
        }
        let mut rules = FlakyRules::new();
        rules.apply(item.get("rules"));
        let mut profile = classify_flaky(&seq, &rules)?;
        profile.case_id = item
            .get("case_id")
            .cloned()
            .unwrap_or(JsonValue::Int((index + 1) as i64));
        profile.name = item
            .get("name")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        per_case.push(profile);
    }
    Ok(per_case)
}

fn slow_subject(subject: &JsonValue) -> Result<Vec<SlowProfile>, OrganError> {
    let cases = match subject.get("cases") {
        Some(JsonValue::Array(items)) if !items.is_empty() => items,
        _ => return Err(OrganError::value_error("slow 模式需要非空 cases 数组")),
    };
    let mut rendered: Vec<SlowProfile> = Vec::new();
    for (index, item) in cases.iter().enumerate() {
        let timings = match item.get("timings") {
            Some(JsonValue::Array(t)) => t,
            _ => {
                return Err(OrganError::value_error(format!(
                    "cases[{}] 需要 timings 数组",
                    index
                )))
            }
        };
        for value in timings.iter() {
            let ok = value.is_null() || matches!(value, JsonValue::Int(_) | JsonValue::Bool(_));
            if !ok {
                return Err(OrganError::value_error("timings 必须是整数毫秒或 null"));
            }
        }
        let mut rules = SlowRules::new();
        rules.apply(item.get("rules"));
        let case_id = item
            .get("case_id")
            .cloned()
            .unwrap_or(JsonValue::Int((index + 1) as i64));
        let suite_name = item
            .get("suite_name")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let classname = item
            .get("classname")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let name = item
            .get("name")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let time_ms = item.get("time_ms").cloned();
        let split = item.get("split").cloned();
        rendered.push(profile_case(
            case_id,
            suite_name,
            classname,
            name,
            time_ms,
            timings,
            split.as_ref(),
            &rules,
        )?);
    }
    Ok(rendered)
}

fn diff_subject(subject: &JsonValue) -> Result<Vec<JsonValue>, OrganError> {
    let rows = match subject.get("rows") {
        Some(JsonValue::Array(items)) => items,
        _ => return Err(OrganError::value_error("diff 模式需要 rows 数组")),
    };
    for (index, row) in rows.iter().enumerate() {
        if row.as_object().is_none() {
            return Err(OrganError::value_error(format!(
                "rows[{}] 必须是对象",
                index
            )));
        }
        for side in ["status_before", "status_after"].iter() {
            if let Some(v) = row.get(side) {
                if !v.is_null() {
                    validate_status(v)?;
                }
            }
        }
    }
    Ok(rows.clone())
}

struct Gate {
    fail_on: JsonValue,
    hit: i64,
    triggered: bool,
    reason: String,
}

fn gate_of(subject: &JsonValue) -> Result<Gate, OrganError> {
    let fail_on = subject.get("fail_on").cloned().unwrap_or(JsonValue::Null);
    let fo = fail_on.as_str().unwrap_or("");
    if !(fo == "flaky" || fo == "new-failures" || fo == "regressions") {
        return Err(OrganError::value_error(
            "fail_on 必须是 flaky/new-failures/regressions 之一",
        ));
    }
    let mut counts: Option<Vec<(String, i64)>> = None;
    if let Some(rows_val) = subject.get("rows") {
        if !rows_val.is_null() {
            let rows = diff_subject(subject)?;
            let classified = classify_rows(&rows);
            counts = Some(diff_counts(&classified));
        }
    }
    let (hit, reason) = if fo == "new-failures" {
        let h = counts
            .as_ref()
            .and_then(|c| c.iter().find(|(k, _)| k == NEW_FAILURES).map(|(_, v)| *v))
            .unwrap_or(0);
        (h, format!("new-failures={}", h))
    } else if fo == "flaky" {
        let profiles = flaky_profiles(subject)?;
        let lc = label_counts(&profiles);
        let h = lc
            .iter()
            .find(|(k, _)| k == LABEL_FLAKY)
            .map(|(_, v)| *v)
            .unwrap_or(0);
        (h, format!("flaky={}", h))
    } else {
        let rendered = slow_subject(subject)?;
        let h = rendered
            .iter()
            .filter(|p| p.regression == Some(true))
            .count() as i64;
        (h, format!("regressions={}", h))
    };
    Ok(Gate {
        fail_on,
        hit,
        triggered: hit > 0,
        reason,
    })
}

struct Views {
    run_id: i64,
    tree: Vec<JsonValue>,
    summary: Vec<(String, Option<i64>)>,
    matrix_rows: usize,
    slow_rows: Vec<SlowRow>,
    previous_run: Option<JsonValue>,
    diff_counts: Option<Vec<(String, i64)>>,
    classified: Vec<(String, JsonValue)>,
}

fn views_of(subject: &JsonValue) -> Result<Views, OrganError> {
    let facts = subject.get("facts").cloned().unwrap_or(JsonValue::Null);
    let runs_ok = facts
        .get("runs")
        .map(|r| r.as_array().is_some())
        .unwrap_or(false);
    if facts.as_object().is_none() || !runs_ok {
        return Err(OrganError::value_error(
            "views 模式需要 facts.runs 数组（输入层的行集合）",
        ));
    }
    let run_id: i64 = match subject.get("run_id") {
        Some(v) if !v.is_null() => py_int(v)?,
        _ => {
            let runs = arr(&facts, "runs");
            if runs.is_empty() {
                return Err(OrganError::value_error("facts.runs 为空且未给 run_id"));
            }
            let mut mx: Option<i64> = None;
            for run in runs.iter() {
                let rid = py_int(run.get("run_id").unwrap_or(&JsonValue::Null))?;
                mx = Some(match mx {
                    Some(m) => m.max(rid),
                    None => rid,
                });
            }
            mx.unwrap_or(0)
        }
    };
    let window_val = window_of(subject)?;
    let window = py_int(&window_val)?;
    let tree = tree_rows(&facts, run_id)?;
    let view_summary = summary_of(&facts, run_id, window)?;
    let matrix_rows = matrix_rows(&facts, run_id, window, &FlakyRules::new())?;
    let slow = slow_rows(&facts, run_id, window, &SlowRules::new())?;
    let previous = previous_run(&facts, run_id)?;
    let mut diff_counts_val: Option<Vec<(String, i64)>> = None;
    let mut classified: Vec<(String, JsonValue)> = Vec::new();
    if let Some(prev) = &previous {
        let prev_id = py_int(prev.get("run_id").unwrap_or(&JsonValue::Null))?;
        let rows = diff_rows(&facts, prev_id, run_id)?;
        classified = classify_rows(&rows);
        diff_counts_val = Some(diff_counts(&classified));
    }
    Ok(Views {
        run_id,
        tree,
        summary: view_summary,
        matrix_rows,
        slow_rows: slow,
        previous_run: previous,
        diff_counts: diff_counts_val,
        classified,
    })
}

fn count_labels(items: &[SlowProfile]) -> Vec<(String, i64)> {
    let mut counts: Vec<(String, i64)> = Vec::new();
    for item in items {
        let label = if item.label.is_empty() {
            "(样本充分)".to_string()
        } else {
            item.label.clone()
        };
        inc(&mut counts, &label);
    }
    counts.sort_by(|a, b| a.0.cmp(&b.0));
    counts
}

// ------------------------------------------------------------------ records
fn junit_records(o: &Outcome, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    if !o.reason.is_empty() {
        let detail = if !o.detail.is_empty() {
            format!("（{}）", o.detail)
        } else {
            String::new()
        };
        let message = format!("文件未入库：{}{}", o.reason, detail);
        records.push(rec(
            basis,
            R_JUNIT_FILE,
            ERROR,
            &message,
            "file",
            ev(vec![
                ("reason", JsonValue::str(o.reason.clone())),
                ("detail", JsonValue::str(o.detail.clone())),
                ("path", JsonValue::str(o.display_path.clone())),
            ]),
        )?);
        return Ok(records);
    }
    records.push(rec(
        basis,
        R_JUNIT_FRAMEWORK,
        INFO,
        &format!("框架识别：{}", o.framework),
        "framework",
        ev(vec![
            ("framework", JsonValue::str(o.framework.clone())),
            ("unknown", JsonValue::Bool(o.framework == FW_UNKNOWN)),
        ]),
    )?);
    for reason in DEGRADED_REASONS.iter() {
        let count = o.degraded_count(reason);
        if count != 0 {
            records.push(rec(
                basis,
                R_JUNIT_DEGRADED,
                WARN,
                &format!("单项降级：{} × {}", reason, count),
                &format!("degraded:{}", reason),
                ev(vec![
                    ("reason", JsonValue::str(reason.to_string())),
                    ("count", JsonValue::Int(count)),
                ]),
            )?);
        }
    }
    Ok(records)
}

fn ingest_records(report: &IngestReport, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for missing in report.missing_paths.iter() {
        records.push(rec(
            basis,
            R_INGEST_MISSING,
            ERROR,
            &format!("路径不存在：{}", missing),
            &format!("missing:{}", missing),
            ev(vec![("path", JsonValue::str(missing.clone()))]),
        )?);
    }
    for reason in REASONS.iter() {
        let paths: Vec<String> = report
            .skipped_reasons
            .iter()
            .find(|(k, _)| k == reason)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        if !paths.is_empty() {
            let mut sorted = paths.clone();
            sorted.sort();
            records.push(rec(
                basis,
                R_JUNIT_FILE,
                ERROR,
                &format!("文件未入库（{}）× {}", reason, paths.len()),
                &format!("skipped:{}", reason),
                ev(vec![
                    ("reason", JsonValue::str(reason.to_string())),
                    (
                        "paths",
                        JsonValue::arr(sorted.iter().map(|p| JsonValue::str(p.clone())).collect()),
                    ),
                ]),
            )?);
        }
    }
    for reason in DEGRADED_REASONS.iter() {
        let count = report
            .degraded_counts
            .iter()
            .find(|(k, _)| k == reason)
            .map(|(_, v)| *v)
            .unwrap_or(0);
        if count != 0 {
            let mut paths: Vec<String> = report
                .degraded_paths
                .iter()
                .find(|(k, _)| k == reason)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            paths.sort();
            records.push(rec(
                basis,
                R_JUNIT_DEGRADED,
                WARN,
                &format!("单项降级：{} × {}", reason, count),
                &format!("degraded:{}", reason),
                ev(vec![
                    ("reason", JsonValue::str(reason.to_string())),
                    ("count", JsonValue::Int(count)),
                    (
                        "paths",
                        JsonValue::arr(paths.iter().map(|p| JsonValue::str(p.clone())).collect()),
                    ),
                ]),
            )?);
        }
    }
    records.push(rec(
        basis,
        R_INGEST_REPORT,
        INFO,
        &summary_line(report),
        "report",
        ev(vec![
            ("files", JsonValue::Int(report.files)),
            ("runs", JsonValue::Int(report.runs)),
            ("cases", JsonValue::Int(report.cases)),
            ("occurrences", JsonValue::Int(report.occurrences)),
            ("skipped", JsonValue::Int(report.skipped)),
            (
                "frameworks",
                JsonValue::arr(
                    report
                        .frameworks
                        .iter()
                        .map(|f| JsonValue::str(f.clone()))
                        .collect(),
                ),
            ),
        ]),
    )?);
    Ok(records)
}

fn flaky_records(per_case: &[FlakyProfile], basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for profile in per_case.iter() {
        let cid = py_int(&profile.case_id)?;
        let frt = profile
            .fail_rate_text
            .clone()
            .unwrap_or_else(|| "None".to_string());
        let message = format!(
            "分型 {}（fail_rate={}，transitions={}，计数 {}）",
            profile.label, frt, profile.transitions, profile.counted_runs
        );
        records.push(rec(
            basis,
            R_FLAKY,
            INFO,
            &message,
            &format!("case:{}", cid),
            ev(vec![
                ("label", JsonValue::str(profile.label.clone())),
                ("fail_rate", opt_str_json(&profile.fail_rate_text)),
                ("flaky_score", opt_str_json(&profile.flaky_score_text)),
                ("transitions", JsonValue::Int(profile.transitions)),
                ("passes", JsonValue::Int(profile.passes)),
                ("fails", JsonValue::Int(profile.fails)),
                ("counted_runs", JsonValue::Int(profile.counted_runs)),
            ]),
        )?);
    }
    let counts = label_counts(per_case);
    let mut sorted: Vec<&(String, i64)> = counts.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let message = format!(
        "分型计数：{}",
        sorted
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<String>>()
            .join(", ")
    );
    records.push(rec(
        basis,
        R_FLAKY_SUMMARY,
        INFO,
        &message,
        "report",
        counts
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
            .collect(),
    )?);
    Ok(records)
}

fn slow_records(rendered: &[SlowProfile], basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for profile in rendered.iter() {
        let cid = py_int(&profile.case_id)?;
        records.push(rec(
            basis,
            R_SLOW,
            INFO,
            &format!("回归={}（{}）", profile.regression_text, profile.note),
            &format!("case:{}", cid),
            ev(vec![
                (
                    "regression",
                    JsonValue::str(profile.regression_text.clone()),
                ),
                ("note", JsonValue::str(profile.note.clone())),
                ("p50", opt_str_json(&profile.p50_text)),
                ("p95", opt_str_json(&profile.p95_text)),
                ("samples", JsonValue::Int(profile.samples)),
                ("base_samples", JsonValue::Int(profile.base_samples)),
                ("curr_samples", JsonValue::Int(profile.curr_samples)),
            ]),
        )?);
        if !profile.label.is_empty() {
            records.push(rec(
                basis,
                R_SLOW_SAMPLE,
                WARN,
                &format!(
                    "样本量降级：{}（samples={}，base={}，curr={}）",
                    profile.label, profile.samples, profile.base_samples, profile.curr_samples
                ),
                &format!("sample:{}", cid),
                ev(vec![
                    ("label", JsonValue::str(profile.label.clone())),
                    ("samples", JsonValue::Int(profile.samples)),
                ]),
            )?);
        }
    }
    let regressions = rendered
        .iter()
        .filter(|p| p.regression == Some(true))
        .count() as i64;
    let undecidable = rendered.iter().filter(|p| p.regression.is_none()).count() as i64;
    let labels = count_labels(rendered);
    records.push(rec(
        basis,
        R_SLOW_SUMMARY,
        INFO,
        &format!("回归清单 {} 条（判不了 {} 条）", regressions, undecidable),
        "report",
        ev(vec![
            ("regressions", JsonValue::Int(regressions)),
            ("undecidable", JsonValue::Int(undecidable)),
            ("labels", obj_from_pairs(&labels)),
        ]),
    )?);
    Ok(records)
}

fn diff_records(
    classified: &[(String, JsonValue)],
    basis: &Basis,
) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for (kind, row) in classified.iter() {
        let before = row.get("status_before").cloned().unwrap_or(JsonValue::Null);
        let after = row.get("status_after").cloned().unwrap_or(JsonValue::Null);
        let bt = if before.truthy() {
            py_str(&before)
        } else {
            "(缺)".to_string()
        };
        let at = if after.truthy() {
            py_str(&after)
        } else {
            "(缺)".to_string()
        };
        let cid_val = row.get("case_id").cloned().unwrap_or(JsonValue::Int(0));
        let cid = py_int(&cid_val)?;
        records.push(rec(
            basis,
            R_DIFF,
            INFO,
            &format!("分类 {}（{}→{}）", kind, bt, at),
            &format!("case:{}", cid),
            ev(vec![
                ("kind", JsonValue::str(kind.clone())),
                ("status_before", before),
                ("status_after", after),
                (
                    "classname",
                    row.get("classname")
                        .cloned()
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
                (
                    "name",
                    row.get("name")
                        .cloned()
                        .unwrap_or_else(|| JsonValue::str("")),
                ),
            ]),
        )?);
    }
    let counts = diff_counts(classified);
    let text = CLASS_ORDER
        .iter()
        .map(|kind| {
            let v = counts
                .iter()
                .find(|(k, _)| k == kind)
                .map(|(_, v)| *v)
                .unwrap_or(0);
            format!("{}={}", kind, v)
        })
        .collect::<Vec<String>>()
        .join(", ");
    records.push(rec(
        basis,
        R_DIFF_SUMMARY,
        INFO,
        &format!("diff 计数：{}", text),
        "report",
        counts
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
            .collect(),
    )?);
    Ok(records)
}

fn opt_int_json(v: &Option<i64>) -> JsonValue {
    match v {
        Some(i) => JsonValue::Int(*i),
        None => JsonValue::Null,
    }
}

fn opt_int_text(v: &Option<i64>) -> String {
    match v {
        Some(i) => i.to_string(),
        None => "None".to_string(),
    }
}

fn views_records(views: &Views, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for suite in views.tree.iter() {
        let name = suite.get("name").cloned().unwrap_or(JsonValue::Null);
        let fail_count = suite.get("fail_count").cloned().unwrap_or(JsonValue::Null);
        let cases_len = suite
            .get("cases")
            .and_then(|c| c.as_array())
            .map(|c| c.len())
            .unwrap_or(0);
        let suite_id = py_int(suite.get("suite_id").unwrap_or(&JsonValue::Null))?;
        records.push(rec(
            basis,
            R_TREE,
            INFO,
            &format!(
                "suite {}：失败 {} / 用例 {}",
                py_str(&name),
                py_str(&fail_count),
                cases_len
            ),
            &format!("tree:{}", suite_id),
            ev(vec![
                (
                    "suite_id",
                    suite.get("suite_id").cloned().unwrap_or(JsonValue::Null),
                ),
                ("name", name),
                ("fail_count", fail_count),
                ("cases", JsonValue::Int(cases_len as i64)),
            ]),
        )?);
    }
    let summary_text = views
        .summary
        .iter()
        .map(|(k, v)| format!("{}={}", k, opt_int_text(v)))
        .collect::<Vec<String>>()
        .join(", ");
    records.push(rec(
        basis,
        R_SUMMARY,
        INFO,
        &format!("summary：{}", summary_text),
        "summary",
        views
            .summary
            .iter()
            .map(|(k, v)| (k.clone(), opt_int_json(v)))
            .collect(),
    )?);
    for srow in views.slow_rows.iter() {
        if let Some(p) = &srow.profile {
            if p.regression == Some(true) {
                let name = srow.row.get("name").cloned().unwrap_or(JsonValue::Null);
                let cid = py_int(srow.row.get("case_id").unwrap_or(&JsonValue::Null))?;
                records.push(rec(
                    basis,
                    R_SLOW,
                    INFO,
                    &format!("回归命中：{}（{}）", py_str(&name), p.note),
                    &format!("slow:{}", cid),
                    ev(vec![
                        ("p50", opt_str_json(&p.p50_text)),
                        ("p95", opt_str_json(&p.p95_text)),
                        ("note", JsonValue::str(p.note.clone())),
                    ]),
                )?);
            }
        }
    }
    for (kind, row) in views.classified.iter() {
        let before = row.get("status_before").cloned().unwrap_or(JsonValue::Null);
        let after = row.get("status_after").cloned().unwrap_or(JsonValue::Null);
        let cid = py_int(row.get("case_id").unwrap_or(&JsonValue::Null))?;
        let bt = if before.truthy() {
            py_str(&before)
        } else {
            "(缺)".to_string()
        };
        let at = if after.truthy() {
            py_str(&after)
        } else {
            "(缺)".to_string()
        };
        records.push(rec(
            basis,
            R_DIFF,
            INFO,
            &format!("分类 {}（{}→{}）", kind, bt, at),
            &format!("diff:{}", cid),
            ev(vec![("kind", JsonValue::str(kind.clone()))]),
        )?);
    }
    match &views.previous_run {
        None => {
            records.push(rec(
                basis,
                R_DIFF_SUMMARY,
                INFO,
                "没有上一棒 run，diff 不判（不猜）",
                "report",
                ev(vec![("previous_run", JsonValue::Null)]),
            )?);
        }
        Some(_) => {
            let counts = match &views.diff_counts {
                Some(c) => c.clone(),
                None => Vec::new(),
            };
            let text = CLASS_ORDER
                .iter()
                .map(|kind| {
                    let v = counts
                        .iter()
                        .find(|(k, _)| k == kind)
                        .map(|(_, v)| *v)
                        .unwrap_or(0);
                    format!("{}={}", kind, v)
                })
                .collect::<Vec<String>>()
                .join(", ");
            records.push(rec(
                basis,
                R_DIFF_SUMMARY,
                INFO,
                &format!("diff 计数：{}", text),
                "report",
                counts
                    .iter()
                    .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
                    .collect(),
            )?);
        }
    }
    records.push(rec(
        basis,
        R_VIEW_DEGRADE,
        INFO,
        "呈现降级：单栏阈值 80 列 / 无颜色按 NO_COLOR 与 tty",
        "view",
        ev(vec![
            ("min_width_single_column", JsonValue::Int(80)),
            ("sparkline_runs", JsonValue::Int(20)),
        ]),
    )?);
    Ok(records)
}

fn dedupe(records: Vec<Record>) -> Vec<Record> {
    let mut seen: Vec<(String, i64)> = Vec::new();
    let mut out: Vec<Record> = Vec::new();
    for r in records {
        let key = r.id.clone();
        let count = match seen.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => {
                e.1 += 1;
                e.1
            }
            None => {
                seen.push((key, 1));
                1
            }
        };
        if count == 1 {
            out.push(r);
        } else {
            let mut r2 = r;
            let path = r2
                .extra
                .iter()
                .find(|(k, _)| k == "path")
                .and_then(|(_, v)| v.as_str())
                .unwrap_or("")
                .to_string();
            let new_path = format!("{}#{}", path, count);
            r2.id = format!("{}@{}", r2.key, new_path);
            for (k, v) in r2.extra.iter_mut() {
                if k == "path" {
                    *v = JsonValue::str(new_path.clone());
                }
            }
            out.push(r2);
        }
    }
    out
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_val = subject
        .get("mode")
        .cloned()
        .unwrap_or_else(|| JsonValue::str(DEFAULT_MODE));
    let mode = mode_val.as_str().unwrap_or("").to_string();
    let mode_ok = MODES.contains(&mode.as_str());
    if !mode_ok {
        return Err(OrganError::value_error(format!(
            "mode 必须是 {} 之一，实际 {}",
            MODES.join("/"),
            mode_val.py_repr()
        )));
    }
    let mut records: Vec<Record> = Vec::new();
    let mut summary: Vec<(String, JsonValue)> = vec![("mode".to_string(), mode_val.clone())];

    if mode == "junit" {
        let outcome = parse_subject(subject)?;
        records.extend(junit_records(&outcome, basis)?);
        let totals = outcome_totals(&outcome);
        summary.push((
            "file".to_string(),
            JsonValue::str(outcome.display_path.clone()),
        ));
        summary.push(("reason".to_string(), JsonValue::str(outcome.reason.clone())));
        summary.push(("detail".to_string(), JsonValue::str(outcome.detail.clone())));
        summary.push((
            "framework".to_string(),
            JsonValue::str(outcome.framework.clone()),
        ));
        summary.push((
            "totals".to_string(),
            JsonValue::obj_owned(
                totals
                    .into_iter()
                    .map(|(k, v)| (k, JsonValue::Int(v)))
                    .collect(),
            ),
        ));
        summary.push((
            "degraded".to_string(),
            JsonValue::obj_owned(
                outcome
                    .degraded
                    .iter()
                    .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
                    .collect(),
            ),
        ));
        summary.push((
            "suites".to_string(),
            JsonValue::Int(outcome.suites.len() as i64),
        ));
        summary.push((
            "cases".to_string(),
            JsonValue::Int(outcome.suites.iter().map(|s| s.cases.len() as i64).sum()),
        ));
    } else if mode == "ingest" {
        let files = files_of(subject)?;
        let mut store = store_of(subject)?;
        let mut report = ingest(&files, &mut store)?;
        let missing_val = subject
            .get("missing_paths")
            .cloned()
            .unwrap_or(JsonValue::Null);
        let missing: Vec<String> = if missing_val.truthy() {
            match &missing_val {
                JsonValue::Array(items) => items.iter().map(py_str).collect(),
                _ => return Err(OrganError::value_error("missing_paths 必须是数组")),
            }
        } else {
            Vec::new()
        };
        report.missing_paths = missing;
        records.extend(ingest_records(&report, basis)?);
        summary.push(("files".to_string(), JsonValue::Int(report.files)));
        summary.push(("runs".to_string(), JsonValue::Int(report.runs)));
        summary.push(("cases".to_string(), JsonValue::Int(report.cases)));
        summary.push((
            "occurrences".to_string(),
            JsonValue::Int(report.occurrences),
        ));
        summary.push(("skipped".to_string(), JsonValue::Int(report.skipped)));
        summary.push((
            "frameworks".to_string(),
            JsonValue::arr(
                report
                    .frameworks
                    .iter()
                    .map(|f| JsonValue::str(f.clone()))
                    .collect(),
            ),
        ));
        summary.push((
            "skipped_reasons".to_string(),
            JsonValue::obj_owned(
                report
                    .skipped_reasons
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            JsonValue::arr(v.iter().map(|p| JsonValue::str(p.clone())).collect()),
                        )
                    })
                    .collect(),
            ),
        ));
        summary.push((
            "degraded_counts".to_string(),
            obj_from_pairs(&report.degraded_counts),
        ));
        summary.push((
            "summary_line".to_string(),
            JsonValue::str(summary_line(&report)),
        ));
    } else if mode == "flaky" {
        let per_case = flaky_profiles(subject)?;
        records.extend(flaky_records(&per_case, basis)?);
        let labels = label_counts(&per_case);
        summary.push(("labels".to_string(), obj_from_pairs(&labels)));
        summary.push(("counts".to_string(), JsonValue::Int(per_case.len() as i64)));
        summary.push(("window".to_string(), window_of(subject)?));
    } else if mode == "slow" {
        let rendered = slow_subject(subject)?;
        records.extend(slow_records(&rendered, basis)?);
        summary.push(("cases".to_string(), JsonValue::Int(rendered.len() as i64)));
        summary.push((
            "regressions".to_string(),
            JsonValue::Int(
                rendered
                    .iter()
                    .filter(|p| p.regression == Some(true))
                    .count() as i64,
            ),
        ));
        summary.push((
            "undecidable".to_string(),
            JsonValue::Int(rendered.iter().filter(|p| p.regression.is_none()).count() as i64),
        ));
        summary.push((
            "labels".to_string(),
            obj_from_pairs(&count_labels(&rendered)),
        ));
    } else if mode == "diff" {
        let rows = diff_subject(subject)?;
        let classified = classify_rows(&rows);
        records.extend(diff_records(&classified, basis)?);
        let counts = diff_counts(&classified);
        let nf = counts
            .iter()
            .find(|(k, _)| k == NEW_FAILURES)
            .map(|(_, v)| *v)
            .unwrap_or(0);
        summary.push(("counts".to_string(), obj_from_pairs(&counts)));
        summary.push(("new_failures".to_string(), JsonValue::Int(nf)));
    } else if mode == "gate" {
        let gate = gate_of(subject)?;
        let verdict = if gate.triggered { ERROR } else { INFO };
        let fo_text = py_str(&gate.fail_on);
        records.push(rec(
            basis,
            R_GATE,
            verdict,
            &format!("门禁 {}：{}", fo_text, gate.reason),
            &format!("gate:{}", fo_text),
            ev(vec![
                ("fail_on", gate.fail_on.clone()),
                ("hit", JsonValue::Int(gate.hit)),
                ("triggered", JsonValue::Bool(gate.triggered)),
                ("reason", JsonValue::str(gate.reason.clone())),
            ]),
        )?);
        summary.push(("fail_on".to_string(), gate.fail_on.clone()));
        summary.push(("hit".to_string(), JsonValue::Int(gate.hit)));
        summary.push(("triggered".to_string(), JsonValue::Bool(gate.triggered)));
        summary.push(("reason".to_string(), JsonValue::str(gate.reason.clone())));
    } else {
        let views = views_of(subject)?;
        records.extend(views_records(&views, basis)?);
        summary.push(("run_id".to_string(), JsonValue::Int(views.run_id)));
        summary.push((
            "tree_suites".to_string(),
            JsonValue::Int(views.tree.len() as i64),
        ));
        summary.push((
            "summary".to_string(),
            JsonValue::obj_owned(
                views
                    .summary
                    .iter()
                    .map(|(k, v)| (k.clone(), opt_int_json(v)))
                    .collect(),
            ),
        ));
        summary.push((
            "matrix_rows".to_string(),
            JsonValue::Int(views.matrix_rows as i64),
        ));
        summary.push((
            "slow_rows".to_string(),
            JsonValue::Int(views.slow_rows.len() as i64),
        ));
        summary.push((
            "diff_counts".to_string(),
            match &views.diff_counts {
                Some(c) => obj_from_pairs(c),
                None => JsonValue::Null,
            },
        ));
    }

    let records = dedupe(records);
    let blocking = records.iter().filter(|r| r.verdict == ERROR).count() as i64;
    let total = records.len() as i64;
    summary.push(("blocking".to_string(), JsonValue::Int(blocking)));
    summary.push(("total".to_string(), JsonValue::Int(total)));
    let message = format!(
        "testdeck 汇总（{} 模式）：{} 条记录，阻断 {} 条",
        mode, total, blocking
    );
    let mut records = records;
    records.push(rec(
        basis,
        R_SUMMARY_RULE,
        INFO,
        &message,
        "report",
        summary,
    )?);
    Ok(records)
}
