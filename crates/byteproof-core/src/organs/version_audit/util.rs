//! Python-compatible helpers: whitespace strip/split, JSON quoting, arbitrary
//! precision non-negative integers (Python `int`).

use organ_core::json;
use std::cmp::Ordering;

pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python `str.strip()` (strips Unicode whitespace plus \x1c-\x1f).
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// Python `str.split()`: split on runs of whitespace, drop empties.
pub fn py_split_ws(s: &str) -> Vec<&str> {
    s.split(is_py_space).filter(|p| !p.is_empty()).collect()
}

/// Python `json.dumps(value, ensure_ascii=False)` for a string.
pub fn quote(s: &str) -> String {
    let mut out = String::new();
    json::write_py_string(&mut out, s);
    out
}

pub fn quote_opt(v: Option<&str>) -> String {
    match v {
        Some(s) => quote(s),
        None => "null".to_string(),
    }
}

pub fn ord_to_i(o: Ordering) -> i32 {
    match o {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

/// Non-negative arbitrary-precision integer kept as canonical decimal digits
/// (no leading zeros, "0" for zero), mirroring Python `int`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nat(String);

impl Nat {
    pub fn zero() -> Nat {
        Nat("0".to_string())
    }

    pub fn from_digits(s: &str) -> Option<Nat> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let trimmed = s.trim_start_matches('0');
        Some(Nat(if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        }))
    }

    pub fn is_zero(&self) -> bool {
        self.0 == "0"
    }

    pub fn to_decimal(&self) -> String {
        self.0.clone()
    }

    /// Return self + n (n small non-negative).
    pub fn inc(&self, n: u32) -> Nat {
        let mut digits: Vec<u8> = self.0.bytes().rev().map(|b| b - b'0').collect();
        let mut carry = n;
        let mut i = 0usize;
        while carry > 0 {
            let d = if i < digits.len() {
                let v = digits[i] as u32 + carry;
                digits[i] = (v % 10) as u8;
                v / 10
            } else {
                let v = carry;
                digits.push((v % 10) as u8);
                v / 10
            };
            carry = d;
            i += 1;
        }
        let s: String = digits.iter().rev().map(|d| (b'0' + d) as char).collect();
        Nat::from_digits(&s).unwrap_or_else(Nat::zero)
    }
}

impl std::fmt::Display for Nat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Ord for Nat {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .len()
            .cmp(&other.0.len())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Nat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
