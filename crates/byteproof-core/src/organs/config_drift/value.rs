//! config-drift value algebra: exact rationals + value-family canonicalisation.
//!
//! 1:1 port of \`auditors/config_drift/value.py\` (itself the judgement subset of
//! the legacy Go \`internal/value\`). Python uses \`fractions.Fraction\` for every
//! comparison; this module carries a small arbitrary-precision integer and
//! rational so quantise/compare/format stay exact.

use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use std::cmp::Ordering;

// ---------------------------------------------------------------------------
// arbitrary precision integer (sign + little-endian base 2^32 limbs)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct BigInt {
    sign: i8,
    mag: Vec<u32>,
}

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt {
            sign: 0,
            mag: Vec::new(),
        }
    }
    pub fn one() -> BigInt {
        BigInt {
            sign: 1,
            mag: vec![1],
        }
    }
    pub fn from_i64(value: i64) -> BigInt {
        if value == 0 {
            return BigInt::zero();
        }
        let sign = if value < 0 { -1 } else { 1 };
        let mut mag = (value as i128).unsigned_abs();
        let mut limbs = Vec::new();
        while mag > 0 {
            limbs.push((mag & 0xFFFF_FFFF) as u32);
            mag >>= 32;
        }
        BigInt { sign, mag: limbs }
    }
    pub fn is_zero(&self) -> bool {
        self.sign == 0
    }
    fn from_mag(sign: i8, mut mag: Vec<u32>) -> BigInt {
        while let Some(&0) = mag.last() {
            mag.pop();
        }
        if mag.is_empty() {
            BigInt::zero()
        } else {
            BigInt { sign, mag }
        }
    }
    fn neg(&self) -> BigInt {
        BigInt {
            sign: -self.sign,
            mag: self.mag.clone(),
        }
    }
    fn cmp_abs(&self, other: &BigInt) -> Ordering {
        cmp_mag(&self.mag, &other.mag)
    }
    fn cmp(&self, other: &BigInt) -> Ordering {
        if self.sign != other.sign {
            return self.sign.cmp(&other.sign);
        }
        match self.sign {
            0 => Ordering::Equal,
            1 => self.cmp_abs(other),
            _ => other.cmp_abs(self),
        }
    }
    fn add(&self, other: &BigInt) -> BigInt {
        if self.sign == 0 {
            return other.clone();
        }
        if other.sign == 0 {
            return self.clone();
        }
        if self.sign == other.sign {
            return BigInt::from_mag(self.sign, add_mag(&self.mag, &other.mag));
        }
        match self.cmp_abs(other) {
            Ordering::Equal => BigInt::zero(),
            Ordering::Greater => BigInt::from_mag(self.sign, sub_mag(&self.mag, &other.mag)),
            Ordering::Less => BigInt::from_mag(other.sign, sub_mag(&other.mag, &self.mag)),
        }
    }
    fn mul(&self, other: &BigInt) -> BigInt {
        if self.sign == 0 || other.sign == 0 {
            return BigInt::zero();
        }
        BigInt::from_mag(self.sign * other.sign, mul_mag(&self.mag, &other.mag))
    }
    fn to_dec_string(&self) -> String {
        if self.sign == 0 {
            return "0".to_string();
        }
        let mut chunks: Vec<u32> = Vec::new();
        let mut mag = self.mag.clone();
        while !mag.is_empty() {
            let (q, r) = divmod_small_mag(&mag, 1_000_000_000);
            chunks.push(r);
            mag = q;
        }
        let mut out = String::new();
        if self.sign < 0 {
            out.push('-');
        }
        out.push_str(&chunks[chunks.len() - 1].to_string());
        for chunk in chunks.iter().rev().skip(1) {
            out.push_str(&format!("{:09}", chunk));
        }
        out
    }
}

fn trim_mag(v: &mut Vec<u32>) {
    while let Some(&0) = v.last() {
        v.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    Ordering::Equal
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let len = a.len().max(b.len());
    let mut out = vec![0u32; len + 1];
    let mut carry: u64 = 0;
    for (i, slot) in out.iter_mut().enumerate().take(len) {
        let x = *a.get(i).unwrap_or(&0) as u64;
        let y = *b.get(i).unwrap_or(&0) as u64;
        let cur = x + y + carry;
        *slot = cur as u32;
        carry = cur >> 32;
    }
    out[len] = carry as u32;
    trim_mag(&mut out);
    out
}

/// Requires \`a >= b\` (magnitudes).
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len()];
    let mut borrow: i64 = 0;
    for i in 0..a.len() {
        let x = a[i] as i64;
        let y = *b.get(i).unwrap_or(&0) as i64;
        let mut cur = x - y - borrow;
        if cur < 0 {
            cur += 1i64 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out[i] = cur as u32;
    }
    trim_mag(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for i in 0..a.len() {
        let mut carry: u64 = 0;
        for j in 0..b.len() {
            let cur = out[i + j] as u64 + a[i] as u64 * b[j] as u64 + carry;
            out[i + j] = cur as u32;
            carry = cur >> 32;
        }
        let mut k = i + b.len();
        while carry > 0 {
            let cur = out[k] as u64 + carry;
            out[k] = cur as u32;
            carry = cur >> 32;
            k += 1;
        }
    }
    trim_mag(&mut out);
    out
}

fn mul_small_mag(a: &[u32], m: u32) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + 1];
    let mut carry: u64 = 0;
    for i in 0..a.len() {
        let cur = a[i] as u64 * m as u64 + carry;
        out[i] = cur as u32;
        carry = cur >> 32;
    }
    out[a.len()] = carry as u32;
    trim_mag(&mut out);
    out
}

fn divmod_small_mag(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut q = vec![0u32; a.len()];
    let mut rem: u64 = 0;
    for i in (0..a.len()).rev() {
        let cur = (rem << 32) | a[i] as u64;
        q[i] = (cur / d as u64) as u32;
        rem = cur % d as u64;
    }
    trim_mag(&mut q);
    (q, rem as u32)
}

fn shl1_mag(a: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + 1];
    let mut carry: u32 = 0;
    for i in 0..a.len() {
        let cur = a[i];
        out[i] = (cur << 1) | carry;
        carry = cur >> 31;
    }
    out[a.len()] = carry;
    trim_mag(&mut out);
    out
}

fn bit_len(a: &[u32]) -> usize {
    match a.last() {
        None => 0,
        Some(&top) => (a.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
    }
}

fn get_bit(a: &[u32], i: usize) -> bool {
    let limb = i / 32;
    if limb >= a.len() {
        return false;
    }
    (a[limb] >> (i % 32)) & 1 == 1
}

/// Schoolbook binary long division on magnitudes.
fn divmod_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if b.is_empty() {
        return (Vec::new(), a.to_vec());
    }
    if cmp_mag(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    let bits = bit_len(a);
    let mut q = vec![0u32; a.len()];
    let mut r: Vec<u32> = Vec::new();
    for i in (0..bits).rev() {
        r = shl1_mag(&r);
        if get_bit(a, i) {
            if r.is_empty() {
                r.push(1);
            } else {
                r[0] |= 1;
            }
        }
        if cmp_mag(&r, b) != Ordering::Less {
            r = sub_mag(&r, b);
            q[i / 32] |= 1u32 << (i % 32);
        }
    }
    trim_mag(&mut q);
    (q, r)
}

fn gcd_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut x = a.to_vec();
    let mut y = b.to_vec();
    trim_mag(&mut x);
    trim_mag(&mut y);
    while !y.is_empty() {
        let (_, r) = divmod_mag(&x, &y);
        x = y;
        y = r;
    }
    x
}

fn pow_small(base: u32, exp: u32) -> BigInt {
    let mut result = BigInt::one();
    let mut b = BigInt::from_i64(base as i64);
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            result = result.mul(&b);
        }
        e >>= 1;
        if e > 0 {
            b = b.mul(&b);
        }
    }
    result
}

// ---------------------------------------------------------------------------
// exact rational (Fraction)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Frac {
    num: BigInt,
    den: BigInt,
}

impl Frac {
    fn new(num: BigInt, den: BigInt) -> Option<Frac> {
        if den.is_zero() {
            return None;
        }
        if num.is_zero() {
            return Some(Frac {
                num: BigInt::zero(),
                den: BigInt::one(),
            });
        }
        let (mut n, mut d) = (num, den);
        if d.sign < 0 {
            n = n.neg();
            d = d.neg();
        }
        let g = gcd_mag(&n.mag, &d.mag);
        let (qn, _) = divmod_mag(&n.mag, &g);
        let (qd, _) = divmod_mag(&d.mag, &g);
        Some(Frac {
            num: BigInt::from_mag(n.sign, qn),
            den: BigInt::from_mag(1, qd),
        })
    }
    fn from_i64(v: i64) -> Frac {
        Frac {
            num: BigInt::from_i64(v),
            den: BigInt::one(),
        }
    }
    fn positive(num: BigInt) -> Frac {
        Frac {
            num,
            den: BigInt::one(),
        }
    }
    fn neg(&self) -> Frac {
        Frac {
            num: self.num.neg(),
            den: self.den.clone(),
        }
    }
    fn add(&self, other: &Frac) -> Frac {
        let n1 = self.num.mul(&other.den);
        let n2 = other.num.mul(&self.den);
        Frac::new(n1.add(&n2), self.den.mul(&other.den)).unwrap()
    }
    fn mul_big(&self, k: &BigInt) -> Frac {
        Frac::new(self.num.mul(k), self.den.clone()).unwrap()
    }
    fn mul_pow10(&self, exp: i64) -> Frac {
        if exp == 0 {
            return self.clone();
        }
        let p = pow_small(10, exp.unsigned_abs() as u32);
        if exp > 0 {
            Frac::new(self.num.mul(&p), self.den.clone()).unwrap()
        } else {
            Frac::new(self.num.clone(), self.den.mul(&p)).unwrap()
        }
    }
    fn mul_pow_base(&self, base: u32, exp: u32) -> Frac {
        if exp == 0 {
            return self.clone();
        }
        let p = pow_small(base, exp);
        Frac::new(self.num.mul(&p), self.den.clone()).unwrap()
    }
    fn cmp(&self, other: &Frac) -> Ordering {
        let l = self.num.mul(&other.den);
        let r = other.num.mul(&self.den);
        l.cmp(&r)
    }
    fn to_frac_string(&self) -> String {
        if self.den.mag.len() == 1 && self.den.mag[0] == 1 && self.den.sign == 1 {
            self.num.to_dec_string()
        } else {
            format!("{}/{}", self.num.to_dec_string(), self.den.to_dec_string())
        }
    }
}

// ---------------------------------------------------------------------------
// value families (value.py)
// ---------------------------------------------------------------------------

pub const FAMILY_QUANTITY: &str = "quantity";
pub const FAMILY_DURATION: &str = "duration";
pub const FAMILY_DECIMAL: &str = "decimal";
pub const FAMILY_BOOL: &str = "bool";
pub const FAMILY_NULL: &str = "null";
pub const FAMILY_STRING: &str = "string";
pub const FAMILY_UNKNOWN: &str = "unknown";

pub const REASON_AMBIGUOUS_UNIT: &str = "ambiguous_unit_family";
pub const REASON_UNKNOWN_FAMILY: &str = "unknown_family";

const BINARY_SUFFIX: [(&str, u32); 6] = [
    ("Ki", 1),
    ("Mi", 2),
    ("Gi", 3),
    ("Ti", 4),
    ("Pi", 5),
    ("Ei", 6),
];
const DECIMAL_SUFFIX: [(&str, i64); 9] = [
    ("n", -9),
    ("u", -6),
    ("m", -3),
    ("k", 3),
    ("M", 6),
    ("G", 9),
    ("T", 12),
    ("P", 15),
    ("E", 18),
];
const AMBIGUOUS_BYTES: [&str; 13] = [
    "B", "KB", "MB", "GB", "TB", "PB", "EB", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB",
];

#[derive(Clone, Debug)]
pub struct Canonical {
    pub family: &'static str,
    pub text: String,
    pub rat: Option<Frac>,
    pub ns: Option<Frac>,
    pub boolean: Option<bool>,
    pub state: String,
}

/// Control-flow result of \`canonicalize\`: a value error (exit 2) or the
/// first-class "indeterminate" outcome (carries the reason node).
pub enum EvalErr {
    Value(OrganError),
    Indeterminate(JsonValue),
}

impl From<OrganError> for EvalErr {
    fn from(e: OrganError) -> EvalErr {
        EvalErr::Value(e)
    }
}

// ---------------------------------------------------------------------------
// Python string helpers
// ---------------------------------------------------------------------------
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn val_err(message: String) -> EvalErr {
    EvalErr::Value(OrganError::value_error(message))
}

// ---------------------------------------------------------------------------
// Python \`float\`-free string -> Fraction parser
// ---------------------------------------------------------------------------

fn parse_digits(cs: &[char], i: &mut usize) -> String {
    let mut out = String::new();
    let mut last_digit = false;
    while *i < cs.len() {
        let c = cs[*i];
        if c.is_ascii_digit() {
            out.push(c);
            last_digit = true;
            *i += 1;
        } else if c == '_' && last_digit && *i + 1 < cs.len() && cs[*i + 1].is_ascii_digit() {
            *i += 1;
        } else {
            break;
        }
    }
    out
}

/// Python \`Fraction(str)\`.
fn py_fraction(s: &str) -> Result<Frac, ()> {
    let trimmed = py_strip(s);
    let cs: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    if cs.is_empty() {
        return Err(());
    }
    let mut sign = 1i32;
    if cs[i] == '+' || cs[i] == '-' {
        if cs[i] == '-' {
            sign = -1;
        }
        i += 1;
    }
    if i >= cs.len() {
        return Err(());
    }
    // lookahead: digit or ".<digit>"
    let starts_number =
        cs[i].is_ascii_digit() || (cs[i] == '.' && i + 1 < cs.len() && cs[i + 1].is_ascii_digit());
    if !starts_number {
        return Err(());
    }
    let int_part = parse_digits(&cs, &mut i);
    if i < cs.len() && cs[i] == '/' {
        // fraction form: numerator must be non-empty
        if int_part.is_empty() {
            return Err(());
        }
        i += 1;
        let den_part = parse_digits(&cs, &mut i);
        if den_part.is_empty() || i != cs.len() {
            return Err(());
        }
        let num = BigInt::from_i64(sign as i64).mul(&dec_string_to_bigint(&int_part));
        let den = dec_string_to_bigint(&den_part);
        if den.is_zero() {
            return Err(());
        }
        let frac = Frac::new(num, den).ok_or(())?;
        return Ok(frac);
    }
    let mut frac_part = String::new();
    if i < cs.len() && cs[i] == '.' {
        i += 1;
        frac_part = parse_digits(&cs, &mut i);
        if int_part.is_empty() && frac_part.is_empty() {
            return Err(());
        }
    } else if int_part.is_empty() {
        return Err(());
    }
    let mut exponent: i64 = 0;
    if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
        i += 1;
        let mut esign: i64 = 1;
        if i < cs.len() && (cs[i] == '+' || cs[i] == '-') {
            if cs[i] == '-' {
                esign = -1;
            }
            i += 1;
        }
        let digits = parse_digits(&cs, &mut i);
        if digits.is_empty() {
            return Err(());
        }
        exponent = match digits.parse::<i64>() {
            Ok(v) => v * esign,
            Err(_) => return Err(()),
        };
    }
    if i != cs.len() {
        return Err(());
    }
    let combined = format!(
        "{}{}",
        if int_part.is_empty() { "0" } else { &int_part },
        frac_part
    );
    let mut value = Frac::positive(dec_string_to_bigint(&combined));
    let scale = frac_part.chars().count() as i64;
    value = value.mul_pow10(exponent - scale);
    if sign < 0 {
        value = value.neg();
    }
    Ok(value)
}

fn dec_string_to_bigint(digits: &str) -> BigInt {
    let mut mag: Vec<u32> = Vec::new();
    for c in digits.chars() {
        if let Some(d) = c.to_digit(10) {
            mag = mul_small_mag(&mag, 10);
            let mut carry = d;
            let mut idx = 0;
            while carry > 0 {
                if idx >= mag.len() {
                    mag.push(0);
                }
                let cur = mag[idx] as u64 + carry as u64;
                mag[idx] = cur as u32;
                carry = (cur >> 32) as u32;
                idx += 1;
            }
            trim_mag(&mut mag);
        }
    }
    BigInt::from_mag(1, mag)
}

fn is_numeric(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    py_fraction(text).is_ok()
}

// ---------------------------------------------------------------------------
// parse_quantity / parse_duration / parse_decimal / parse_bool
// ---------------------------------------------------------------------------

pub fn parse_quantity(text: &JsonValue) -> Result<Frac, EvalErr> {
    let owned = py_str(text);
    let raw_full = py_strip(&owned);
    if raw_full.is_empty() {
        return Err(val_err("empty quantity".to_string()));
    }
    let original = raw_full.to_string();
    let mut raw = raw_full.to_string();
    let mut sign = 1i32;
    if raw.starts_with('+') || raw.starts_with('-') {
        if raw.starts_with('-') {
            sign = -1;
        }
        raw = raw[1..].to_string();
    }
    if raw.is_empty() {
        return Err(val_err("quantity has sign but no number".to_string()));
    }
    for suffix in AMBIGUOUS_BYTES.iter() {
        if let Some(prefix) = raw.strip_suffix(suffix) {
            if is_numeric(prefix) {
                return Err(EvalErr::Indeterminate(JsonValue::str(
                    REASON_AMBIGUOUS_UNIT.to_string(),
                )));
            }
        }
    }

    let mut number = raw.clone();
    let mut suffix = String::new();
    let mut exponent = String::new();
    for (index, ch) in raw.char_indices() {
        if ch == 'e' || ch == 'E' {
            number = raw[..index].to_string();
            exponent = raw[index + ch.len_utf8()..].to_string();
            break;
        }
    }
    if exponent.is_empty() {
        let mut matched = false;
        let binary: [&str; 6] = ["Ki", "Mi", "Gi", "Ti", "Pi", "Ei"];
        for candidate in binary.iter() {
            if let Some(head) = raw.strip_suffix(candidate) {
                number = head.to_string();
                suffix = candidate.to_string();
                matched = true;
                break;
            }
        }
        if !matched {
            let decimal: [&str; 9] = ["n", "u", "m", "k", "M", "G", "T", "P", "E"];
            for candidate in decimal.iter() {
                if let Some(head) = raw.strip_suffix(candidate) {
                    number = head.to_string();
                    suffix = candidate.to_string();
                    break;
                }
            }
        }
    }
    if !exponent.is_empty() && !suffix.is_empty() {
        return Err(val_err(format!(
            "exponent and suffix are mutually exclusive: {}",
            py_str(text)
        )));
    }
    let mut value = if number.is_empty() {
        Frac::from_i64(0)
    } else {
        match py_fraction(&number) {
            Ok(v) => v,
            Err(_) => return Err(val_err(format!("bad quantity number: {}", original))),
        }
    };
    if !exponent.is_empty() {
        let exp_value = match py_int(&exponent) {
            Some(v) => v,
            None => return Err(val_err(format!("bad exponent: {}", py_str(text)))),
        };
        value = value.mul_pow10(exp_value);
    } else if let Some((_, e)) = BINARY_SUFFIX.iter().find(|(k, _)| *k == suffix) {
        value = value.mul_pow_base(1024, *e);
    } else if let Some((_, e)) = DECIMAL_SUFFIX.iter().find(|(k, _)| *k == suffix) {
        value = value.mul_pow10(*e);
    }
    if sign < 0 {
        value = value.neg();
    }
    Ok(value)
}

/// Python \`int(str)\` for the exponent forms seen here.
fn py_int(text: &str) -> Option<i64> {
    let trimmed = py_strip(text);
    let cs: Vec<char> = trimmed.chars().collect();
    if cs.is_empty() {
        return None;
    }
    let mut i = 0;
    let neg = if cs[0] == '-' {
        i = 1;
        true
    } else if cs[0] == '+' {
        i = 1;
        false
    } else {
        false
    };
    let digits = parse_digits(&cs, &mut i);
    if digits.is_empty() || i != cs.len() {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    Some(if neg { -value } else { value })
}

const DURATION_UNITS: [(&str, i64); 8] = [
    ("ns", 1),
    ("us", 1000),
    ("µs", 1000),
    ("μs", 1000),
    ("ms", 1_000_000),
    ("s", 1_000_000_000),
    ("m", 60_000_000_000),
    ("h", 3_600_000_000_000),
];

pub fn parse_duration(text: &JsonValue) -> Result<Frac, EvalErr> {
    let owned = py_str(text);
    let raw_full = py_strip(&owned);
    if raw_full.is_empty() {
        return Err(val_err("empty duration".to_string()));
    }
    let mut raw = raw_full.to_string();
    let mut sign = 1i32;
    if raw.starts_with('+') || raw.starts_with('-') {
        if raw.starts_with('-') {
            sign = -1;
        }
        raw = raw[1..].to_string();
    }
    if raw == "0" || raw == "0s" {
        return Ok(Frac::from_i64(0));
    }
    if raw.is_empty() {
        return Err(val_err("duration has sign but no value".to_string()));
    }
    let cs: Vec<char> = raw.chars().collect();
    let total = Frac::from_i64(0);
    let mut total_accum = total;
    let mut index = 0usize;
    while index < cs.len() {
        let start = index;
        let mut dot = false;
        let mut digits = 0usize;
        while index < cs.len() {
            let ch = cs[index];
            if ch.is_ascii_digit() {
                digits += 1;
                index += 1;
                continue;
            }
            if ch == '.' && !dot {
                dot = true;
                index += 1;
                continue;
            }
            break;
        }
        if digits == 0 {
            return Err(val_err(format!(
                "duration: expected number at offset {}: {}",
                start,
                py_str(text)
            )));
        }
        let number: String = cs[start..index].iter().collect();
        let unit_start = index;
        while index < cs.len() && !cs[index].is_ascii_digit() && cs[index] != '.' {
            index += 1;
        }
        let unit: String = cs[unit_start..index].iter().collect();
        let scale = match DURATION_UNITS.iter().find(|(k, _)| *k == unit) {
            Some((_, v)) => *v,
            None => {
                return Err(val_err(format!(
                    "duration: unknown unit {} in {}",
                    JsonValue::str(unit).py_repr(),
                    py_str(text)
                )))
            }
        };
        let parsed = match py_fraction(&number) {
            Ok(v) => v,
            Err(_) => {
                return Err(val_err(format!(
                    "duration: expected number at offset {}: {}",
                    start,
                    py_str(text)
                )))
            }
        };
        total_accum = total_accum.add(&parsed.mul_big(&BigInt::from_i64(scale)));
    }
    if sign < 0 {
        total_accum = total_accum.neg();
    }
    Ok(total_accum)
}

pub fn parse_decimal(text: &JsonValue) -> Result<Frac, EvalErr> {
    let owned = py_str(text);
    match py_fraction(py_strip(&owned)) {
        Ok(v) => Ok(v),
        Err(_) => Err(val_err(format!("bad decimal: {}", text.py_repr()))),
    }
}

const YAML11_BOOL: [(&str, bool); 8] = [
    ("y", true),
    ("yes", true),
    ("on", true),
    ("true", true),
    ("n", false),
    ("no", false),
    ("off", false),
    ("false", false),
];

pub fn parse_bool(text: &JsonValue) -> Result<bool, EvalErr> {
    let owned = py_str(text);
    let key = py_strip(&owned).to_lowercase();
    match YAML11_BOOL.iter().find(|(k, _)| *k == key) {
        Some((_, v)) => Ok(*v),
        None => Err(val_err(format!("bad bool: {}", text.py_repr()))),
    }
}

// ---------------------------------------------------------------------------
// canonicalize / compare
// ---------------------------------------------------------------------------

pub fn canonicalize(node: &JsonValue) -> Result<Canonical, EvalErr> {
    if node.is_null() {
        return Ok(Canonical {
            family: FAMILY_NULL,
            text: String::new(),
            rat: None,
            ns: None,
            boolean: None,
            state: "absent".to_string(),
        });
    }
    if node.as_object().is_none() {
        return Err(val_err("值节点必须是对象或 null".to_string()));
    }
    let declared = node.get("family").cloned().unwrap_or(JsonValue::Null);
    if declared.as_str() == Some(FAMILY_NULL) {
        let state_val = node
            .get("state")
            .cloned()
            .unwrap_or_else(|| JsonValue::str("null"));
        let state = match state_val.as_str() {
            Some(s) if s == "absent" || s == "null" || s == "empty" => s.to_string(),
            _ => {
                return Err(val_err(
                    "null 的 state 必须是 absent/null/empty".to_string(),
                ))
            }
        };
        return Ok(Canonical {
            family: FAMILY_NULL,
            text: String::new(),
            rat: None,
            ns: None,
            boolean: None,
            state,
        });
    }
    let raw: &JsonValue = match node.get("raw") {
        Some(v) if !v.is_null() => v,
        _ => match node.get("value") {
            Some(v) if !v.is_null() => v,
            _ => return Err(val_err("值节点缺少 raw/value".to_string())),
        },
    };
    if declared.as_str() == Some(FAMILY_UNKNOWN) {
        let reason = node
            .get("reason")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(REASON_UNKNOWN_FAMILY));
        return Err(EvalErr::Indeterminate(reason));
    }
    if declared.as_str() == Some(FAMILY_STRING) {
        return Ok(Canonical {
            family: FAMILY_STRING,
            text: py_str(raw),
            rat: None,
            ns: None,
            boolean: None,
            state: String::new(),
        });
    }
    if declared.as_str() == Some(FAMILY_QUANTITY) {
        return Ok(Canonical {
            family: FAMILY_QUANTITY,
            text: py_str(raw),
            rat: Some(parse_quantity(raw)?),
            ns: None,
            boolean: None,
            state: String::new(),
        });
    }
    if declared.as_str() == Some(FAMILY_DURATION) {
        return Ok(Canonical {
            family: FAMILY_DURATION,
            text: py_str(raw),
            rat: None,
            ns: Some(parse_duration(raw)?),
            boolean: None,
            state: String::new(),
        });
    }
    if declared.as_str() == Some(FAMILY_DECIMAL) {
        return Ok(Canonical {
            family: FAMILY_DECIMAL,
            text: py_str(raw),
            rat: Some(parse_decimal(raw)?),
            ns: None,
            boolean: None,
            state: String::new(),
        });
    }
    if declared.as_str() == Some(FAMILY_BOOL) {
        return Ok(Canonical {
            family: FAMILY_BOOL,
            text: py_str(raw),
            rat: None,
            ns: None,
            boolean: Some(parse_bool(raw)?),
            state: String::new(),
        });
    }
    Err(val_err(format!("未知值族：{}", declared.py_repr())))
}

/// \`\`(equal, indeterminate_reason)\`\` — only the equality bit is ever used.
pub fn compare(left: &Canonical, right: &Canonical) -> bool {
    if left.family != right.family {
        return false;
    }
    match left.family {
        FAMILY_QUANTITY | FAMILY_DECIMAL => match (&left.rat, &right.rat) {
            (Some(a), Some(b)) => a.cmp(b) == Ordering::Equal,
            (None, None) => true,
            _ => false,
        },
        FAMILY_DURATION => match (&left.ns, &right.ns) {
            (Some(a), Some(b)) => a.cmp(b) == Ordering::Equal,
            (None, None) => true,
            _ => false,
        },
        FAMILY_BOOL => left.boolean == right.boolean,
        FAMILY_NULL => left.state == right.state,
        _ => left.text == right.text,
    }
}

pub fn frac_to_string(f: &Frac) -> String {
    f.to_frac_string()
}

pub fn frac_cmp(a: &Frac, b: &Frac) -> Ordering {
    a.cmp(b)
}
