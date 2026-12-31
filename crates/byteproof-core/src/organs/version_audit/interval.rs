//! Hand-rolled interval algebra: 1:1 port of \`interval.py\`.
//! (Backtick-safe comment.)

use super::semver_core::{self, SemVer};
use super::util::{ord_to_i, py_split_ws, py_strip, Nat};
use organ_core::exit::OrganError;
use regex::Regex;
use std::cmp::Ordering;
use std::sync::LazyLock;

static RE_COMPARATOR_SHAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\^|~|>=|<=|>|<|=)?\s*(.+)$").unwrap());

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundV {
    NegInf,
    Inf,
    Ver(Nat, Nat, Nat),
}

#[derive(Clone, Debug)]
pub struct Bound {
    pub v: BoundV,
    pub pre: Option<String>,
}

impl Bound {
    pub fn neg_inf() -> Bound {
        Bound {
            v: BoundV::NegInf,
            pre: None,
        }
    }
    pub fn inf() -> Bound {
        Bound {
            v: BoundV::Inf,
            pre: None,
        }
    }
}

pub fn is_inf(v: &BoundV) -> bool {
    matches!(v, BoundV::NegInf | BoundV::Inf)
}

fn bound_from(version_string: Option<&str>) -> Bound {
    let s = match version_string {
        None | Some("") => return Bound::inf(),
        Some(s) => s,
    };
    match SemVer::new(s) {
        None => Bound::inf(),
        Some(parsed) => {
            let pre = if parsed.prerelease.is_empty() {
                None
            } else {
                Some(
                    parsed
                        .prerelease
                        .iter()
                        .map(|p| p.display())
                        .collect::<Vec<_>>()
                        .join("."),
                )
            };
            Bound {
                v: BoundV::Ver(parsed.major, parsed.minor, parsed.patch),
                pre,
            }
        }
    }
}

fn cmp_identifier(a: &str, b: &str) -> i32 {
    let a_num = !a.is_empty() && a.bytes().all(|x| x.is_ascii_digit());
    let b_num = !b.is_empty() && b.bytes().all(|x| x.is_ascii_digit());
    if a_num && b_num {
        let na = Nat::from_digits(a).unwrap();
        let nb = Nat::from_digits(b).unwrap();
        return ord_to_i(na.cmp(&nb));
    }
    if a_num {
        return -1;
    }
    if b_num {
        return 1;
    }
    if a == b {
        return 0;
    }
    if a < b {
        -1
    } else {
        1
    }
}

fn cmp_pre(a: Option<&str>, b: Option<&str>) -> i32 {
    match (a, b) {
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
        (Some(x), Some(y)) => {
            let ap: Vec<&str> = x.split('.').collect();
            let bp: Vec<&str> = y.split('.').collect();
            let n = ap.len().min(bp.len());
            for i in 0..n {
                let c = cmp_identifier(ap[i], bp[i]);
                if c != 0 {
                    return c;
                }
            }
            if ap.len() == bp.len() {
                0
            } else if ap.len() < bp.len() {
                -1
            } else {
                1
            }
        }
    }
}

pub fn cmp_bound(a: &Bound, b: &Bound) -> i32 {
    let va = &a.v;
    let vb = &b.v;
    if is_inf(va) && is_inf(vb) {
        if va == vb {
            return 0;
        }
        return if *va == BoundV::NegInf { -1 } else { 1 };
    }
    if is_inf(va) {
        return if *va == BoundV::NegInf { -1 } else { 1 };
    }
    if is_inf(vb) {
        return if *vb == BoundV::NegInf { 1 } else { -1 };
    }
    if va != vb {
        let ord = match (va, vb) {
            (BoundV::Ver(a1, a2, a3), BoundV::Ver(b1, b2, b3)) => {
                a1.cmp(b1).then_with(|| a2.cmp(b2)).then_with(|| a3.cmp(b3))
            }
            _ => Ordering::Equal,
        };
        return ord_to_i(ord);
    }
    cmp_pre(a.pre.as_deref(), b.pre.as_deref())
}

fn next_major(parsed: &SemVer) -> Bound {
    Bound {
        v: BoundV::Ver(parsed.major.inc(1), Nat::zero(), Nat::zero()),
        pre: Some("0".to_string()),
    }
}

fn next_minor(parsed: &SemVer) -> Bound {
    Bound {
        v: BoundV::Ver(parsed.major.clone(), parsed.minor.inc(1), Nat::zero()),
        pre: Some("0".to_string()),
    }
}

fn next_patch(parsed: &SemVer) -> Bound {
    Bound {
        v: BoundV::Ver(
            parsed.major.clone(),
            parsed.minor.clone(),
            parsed.patch.inc(1),
        ),
        pre: Some("0".to_string()),
    }
}

#[derive(Clone, Debug)]
pub struct CBounds {
    pub lo: Bound,
    pub hi: Bound,
    pub exclusive_lo: bool,
    pub exclusive_hi: bool,
}

pub fn comparator_to_bounds(comp: &str) -> Result<CBounds, OrganError> {
    if comp == "*" || comp.is_empty() {
        return Ok(CBounds {
            lo: Bound::neg_inf(),
            hi: Bound::inf(),
            exclusive_lo: false,
            exclusive_hi: false,
        });
    }
    let caps = match RE_COMPARATOR_SHAPE.captures(comp) {
        Some(c) => c,
        None => {
            return Err(OrganError::value_error(format!(
                "区间代数：无法识别的比较器 \"{}\"",
                comp
            )))
        }
    };
    let op = caps.get(1).map(|m| m.as_str()).unwrap_or("=");
    let target = caps.get(2).unwrap().as_str();
    let parsed = match SemVer::new(target) {
        Some(p) => p,
        None => {
            return Err(OrganError::value_error(format!(
                "区间代数：比较器 \"{}\" 的版本部分不可解析",
                comp
            )))
        }
    };
    let base = bound_from(Some(target));
    let mut exclusive_lo = false;
    let mut exclusive_hi = false;
    let (lo, hi) = match op {
        ">=" => (base, Bound::inf()),
        ">" => {
            exclusive_lo = true;
            (base, Bound::inf())
        }
        "<" => {
            exclusive_hi = true;
            (Bound::neg_inf(), base)
        }
        "<=" => (Bound::neg_inf(), base),
        "=" => (base.clone(), base),
        "^" => {
            let hi = if parsed.major.cmp(&Nat::zero()) == Ordering::Greater {
                next_major(&parsed)
            } else if parsed.minor.cmp(&Nat::zero()) == Ordering::Greater {
                next_minor(&parsed)
            } else {
                next_patch(&parsed)
            };
            (base, hi)
        }
        "~" => (base, next_minor(&parsed)),
        other => {
            return Err(OrganError::value_error(format!(
                "区间代数：未实现的比较器运算符 \"{}\"",
                other
            )))
        }
    };
    Ok(CBounds {
        lo,
        hi,
        exclusive_lo,
        exclusive_hi,
    })
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub lo: Bound,
    pub hi: Bound,
    pub exclusive_lo: bool,
    pub exclusive_hi: bool,
}

pub struct Norm {
    pub branches: Vec<Branch>,
}

pub fn normalize_range(raw_range: &str) -> Result<Option<Norm>, OrganError> {
    let expanded = match semver_core::valid_range(raw_range) {
        Some(e) => e,
        None => return Ok(None),
    };
    let branches: Vec<&str> = expanded
        .split("||")
        .map(py_strip)
        .filter(|p| !p.is_empty())
        .collect();
    let mut norm_branches: Vec<Branch> = Vec::new();
    for branch in branches {
        let comps = py_split_ws(branch);
        let mut lo = Bound::neg_inf();
        let mut hi = Bound::inf();
        let mut exclusive_lo = false;
        let mut exclusive_hi = false;
        for comp in comps {
            let b = comparator_to_bounds(comp)?;
            if !is_inf(&b.lo.v) {
                let cl = cmp_bound(&b.lo, &lo);
                if cl > 0 {
                    lo = b.lo.clone();
                    exclusive_lo = b.exclusive_lo;
                } else if cl == 0 {
                    exclusive_lo = exclusive_lo || b.exclusive_lo;
                }
            }
            if !is_inf(&b.hi.v) {
                let ch = cmp_bound(&b.hi, &hi);
                if ch < 0 {
                    hi = b.hi.clone();
                    exclusive_hi = b.exclusive_hi;
                } else if ch == 0 {
                    exclusive_hi = exclusive_hi || b.exclusive_hi;
                }
            }
        }
        norm_branches.push(Branch {
            lo,
            hi,
            exclusive_lo,
            exclusive_hi,
        });
    }
    Ok(Some(Norm {
        branches: norm_branches,
    }))
}

pub fn branch_is_empty(branch: &Branch) -> bool {
    let c = cmp_bound(&branch.lo, &branch.hi);
    if c > 0 {
        return true;
    }
    if c == 0 {
        return branch.exclusive_lo || branch.exclusive_hi;
    }
    false
}

pub fn range_is_empty(raw_range: &str) -> Result<Option<bool>, OrganError> {
    match normalize_range(raw_range)? {
        None => Ok(None),
        Some(norm) => Ok(Some(norm.branches.iter().all(branch_is_empty))),
    }
}

pub fn intersect_branches(a: &Branch, b: &Branch) -> Option<Branch> {
    let clo = cmp_bound(&a.lo, &b.lo);
    let lo = if clo >= 0 { a.lo.clone() } else { b.lo.clone() };
    let lo_exclusive = if clo == 0 {
        a.exclusive_lo || b.exclusive_lo
    } else if clo > 0 {
        a.exclusive_lo
    } else {
        b.exclusive_lo
    };
    let chi = cmp_bound(&a.hi, &b.hi);
    let hi = if chi <= 0 { a.hi.clone() } else { b.hi.clone() };
    let hi_exclusive = if chi == 0 {
        a.exclusive_hi || b.exclusive_hi
    } else if chi < 0 {
        a.exclusive_hi
    } else {
        b.exclusive_hi
    };
    let merged = Branch {
        lo,
        hi,
        exclusive_lo: lo_exclusive,
        exclusive_hi: hi_exclusive,
    };
    if branch_is_empty(&merged) {
        None
    } else {
        Some(merged)
    }
}

pub struct IntersectResult {
    pub empty: Option<bool>,
}

pub fn intersect_ranges(ranges: &[String]) -> Result<IntersectResult, OrganError> {
    let mut norms: Vec<Option<Norm>> = Vec::new();
    for r in ranges {
        norms.push(normalize_range(r)?);
    }
    let invalid = norms.iter().position(|n| n.is_none());
    if invalid.is_some() {
        return Ok(IntersectResult { empty: None });
    }
    let mut acc: Vec<Branch> = vec![Branch {
        lo: Bound::neg_inf(),
        hi: Bound::inf(),
        exclusive_lo: false,
        exclusive_hi: false,
    }];
    for (i, norm) in norms.iter().enumerate() {
        let norm = norm.as_ref().unwrap();
        let mut nxt: Vec<Branch> = Vec::new();
        for cur in &acc {
            for branch in &norm.branches {
                if let Some(merged) = intersect_branches(cur, branch) {
                    nxt.push(merged);
                }
            }
        }
        acc = nxt;
        if acc.is_empty() {
            let _ = i;
            return Ok(IntersectResult { empty: Some(true) });
        }
    }
    Ok(IntersectResult {
        empty: Some(acc.is_empty()),
    })
}

pub fn sort_versions(versions: &[String]) -> Vec<String> {
    let mut out = versions.to_vec();
    out.sort_by(|a, b| cmp_version_str(a, b));
    out
}

fn cmp_version_str(a: &str, b: &str) -> Ordering {
    let va = semver_core::parse(a).is_some();
    let vb = semver_core::parse(b).is_some();
    if va && vb {
        let c = semver_core::compare(a, b);
        if c != 0 {
            return if c < 0 {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
    } else if va {
        return Ordering::Less;
    } else if vb {
        return Ordering::Greater;
    }
    a.cmp(b)
}
