//! semver range-semantics core (strict mode): 1:1 port of \`semver_core.py\`
//! (itself a rewrite of node-semver 7.8.5 strict mode).

use super::util::{ord_to_i, py_split_ws, py_strip, Nat};
use regex::Regex;
use std::cmp::Ordering;
use std::sync::LazyLock;

const MAX_LENGTH: usize = 256;

const NUMERIC: &str = r"0|[1-9]\d*";
const NONNUMERIC: &str = r"\d*[a-zA-Z-][a-zA-Z0-9-]*";

fn prerelease_id_pat() -> String {
    format!("(?:{}|{})", NONNUMERIC, NUMERIC)
}

fn prerelease_pat() -> String {
    let id = prerelease_id_pat();
    format!("(?:-({}(?:\\.{})*))", id, id)
}

fn build_pat() -> String {
    r"(?:\+([a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*))".to_string()
}

fn fullplain_pat() -> String {
    format!(
        "v?({})\\.({})\\.({}){}?{}?",
        NUMERIC,
        NUMERIC,
        NUMERIC,
        prerelease_pat(),
        build_pat()
    )
}

fn xrange_id_pat() -> String {
    format!("{}|x|X|\\*", NUMERIC)
}

fn xrangeplain_pat() -> String {
    let id = xrange_id_pat();
    format!(
        "[v=\\s]*({})(?:\\.({})(?:\\.({})(?:{})?{}?)?)?",
        id,
        id,
        id,
        prerelease_pat(),
        build_pat()
    )
}

static RE_FULL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^v?({})\\.({})\\.({}){}?{}?$",
        NUMERIC,
        NUMERIC,
        NUMERIC,
        prerelease_pat(),
        build_pat()
    ))
    .unwrap()
});
static RE_XRANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^((?:<|>)?=?)\\s*{}$", xrangeplain_pat())).unwrap()
});
static RE_TILDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^(?:~>?){}$", xrangeplain_pat())).unwrap());
static RE_CARET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^(?:\\^){}$", xrangeplain_pat())).unwrap());
static RE_COMPARATOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^((?:<|>)?=?)\\s*({})$|^$", fullplain_pat())).unwrap()
});
static RE_COMPARATORTRIM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "(\\s*)((?:<|>)?=?)\\s*({}|{})",
        fullplain_pat(),
        xrangeplain_pat()
    ))
    .unwrap()
});
static RE_TILDETRIM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\s*)(?:~>?)\s+").unwrap());
static RE_CARETTRIM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\s*)(?:\^)\s+").unwrap());
static RE_HYPHENRANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^\\s*({})\\s+-\\s+({})\\s*$",
        xrangeplain_pat(),
        xrangeplain_pat()
    ))
    .unwrap()
});
static RE_STAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(<|>)?=?\s*\*").unwrap());
static RE_GTE0: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*>=\s*0\.0\.0\s*$").unwrap());
static RE_BUILD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&build_pat()).unwrap());
static RE_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

fn is_x(ident: Option<&str>) -> bool {
    match ident {
        None => true,
        Some(s) => s.to_lowercase() == "x" || s == "*",
    }
}

fn inc_str(s: &str) -> String {
    match Nat::from_digits(s) {
        Some(n) => n.inc(1).to_decimal(),
        None => s.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreId {
    Num(Nat),
    Str(String),
}

impl PreId {
    pub fn display(&self) -> String {
        match self {
            PreId::Num(n) => n.to_decimal(),
            PreId::Str(s) => s.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SemVer {
    pub major: Nat,
    pub minor: Nat,
    pub patch: Nat,
    pub prerelease: Vec<PreId>,
}

fn cmp_to_i(o: Ordering) -> i32 {
    ord_to_i(o)
}

fn compare_identifiers(a: &PreId, b: &PreId) -> i32 {
    let a_num = matches!(a, PreId::Num(_));
    let b_num = matches!(b, PreId::Num(_));
    if a_num && b_num {
        if let (PreId::Num(na), PreId::Num(nb)) = (a, b) {
            return cmp_to_i(na.cmp(nb));
        }
    }
    let a_s = match a {
        PreId::Num(n) => n.to_decimal(),
        PreId::Str(s) => s.clone(),
    };
    let b_s = match b {
        PreId::Num(n) => n.to_decimal(),
        PreId::Str(s) => s.clone(),
    };
    let a_digit = !a_s.is_empty() && a_s.bytes().all(|x| x.is_ascii_digit());
    let b_digit = !b_s.is_empty() && b_s.bytes().all(|x| x.is_ascii_digit());
    if a_digit && b_digit {
        let ia = Nat::from_digits(&a_s).unwrap();
        let ib = Nat::from_digits(&b_s).unwrap();
        return cmp_to_i(ia.cmp(&ib));
    }
    if a_digit {
        return -1;
    }
    if b_digit {
        return 1;
    }
    if a_s == b_s {
        return 0;
    }
    if a_s < b_s {
        -1
    } else {
        1
    }
}

impl SemVer {
    pub fn new(version: &str) -> Option<SemVer> {
        if version.chars().count() > MAX_LENGTH {
            return None;
        }
        let trimmed = py_strip(version);
        let caps = RE_FULL.captures(trimmed)?;
        let major = Nat::from_digits(caps.get(1)?.as_str())?;
        let minor = Nat::from_digits(caps.get(2)?.as_str())?;
        let patch = Nat::from_digits(caps.get(3)?.as_str())?;
        let mut prerelease = Vec::new();
        if let Some(pre) = caps.get(4) {
            for ident in pre.as_str().split('.') {
                if !ident.is_empty() && ident.bytes().all(|b| b.is_ascii_digit()) {
                    prerelease.push(PreId::Num(Nat::from_digits(ident)?));
                } else {
                    prerelease.push(PreId::Str(ident.to_string()));
                }
            }
        }
        Some(SemVer {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn version(&self) -> String {
        let mut text = format!("{}.{}.{}", self.major, self.minor, self.patch);
        if !self.prerelease.is_empty() {
            text.push('-');
            let parts: Vec<String> = self.prerelease.iter().map(|p| p.display()).collect();
            text.push_str(&parts.join("."));
        }
        text
    }

    pub fn compare(&self, other: &SemVer) -> i32 {
        if self.version() == other.version() {
            return 0;
        }
        let main = self.compare_main(other);
        if main != 0 {
            return main;
        }
        self.compare_pre(other)
    }

    fn compare_main(&self, other: &SemVer) -> i32 {
        for (left, right) in [
            (&self.major, &other.major),
            (&self.minor, &other.minor),
            (&self.patch, &other.patch),
        ] {
            match left.cmp(right) {
                Ordering::Less => return -1,
                Ordering::Greater => return 1,
                Ordering::Equal => {}
            }
        }
        0
    }

    fn compare_pre(&self, other: &SemVer) -> i32 {
        if !self.prerelease.is_empty() && other.prerelease.is_empty() {
            return -1;
        }
        if self.prerelease.is_empty() && !other.prerelease.is_empty() {
            return 1;
        }
        if self.prerelease.is_empty() && other.prerelease.is_empty() {
            return 0;
        }
        let mut index = 0usize;
        loop {
            let a = self.prerelease.get(index);
            let b = other.prerelease.get(index);
            match (a, b) {
                (None, None) => return 0,
                (_, None) => return 1,
                (None, _) => return -1,
                (Some(x), Some(y)) => {
                    if x == y {
                        index += 1;
                        continue;
                    }
                    return compare_identifiers(x, y);
                }
            }
        }
    }
}

pub fn parse(version: &str) -> Option<SemVer> {
    SemVer::new(version)
}

pub fn compare(a: &str, b: &str) -> i32 {
    match (SemVer::new(a), SemVer::new(b)) {
        (Some(x), Some(y)) => x.compare(&y),
        _ => 0,
    }
}

fn cmp_test(version: &SemVer, operator: &str, other: &SemVer) -> bool {
    let c = version.compare(other);
    match operator {
        "" => c == 0,
        "<" => c < 0,
        "<=" => c <= 0,
        ">" => c > 0,
        ">=" => c >= 0,
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub struct Comparator {
    pub operator: String,
    pub semver: Option<SemVer>,
    pub value: String,
}

impl Comparator {
    pub fn new(comp_in: &str) -> Option<Comparator> {
        let stripped = py_strip(comp_in);
        let comp = py_split_ws(stripped).join(" ");
        let caps = RE_COMPARATOR.captures(&comp)?;
        let mut operator = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
        if operator == "=" {
            operator = String::new();
        }
        let ver = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if ver.is_empty() {
            return Some(Comparator {
                operator,
                semver: None,
                value: String::new(),
            });
        }
        let sv = SemVer::new(ver)?;
        let value = format!("{}{}", operator, sv.version());
        Some(Comparator {
            operator,
            semver: Some(sv),
            value,
        })
    }

    pub fn test_semver(&self, version: &SemVer) -> bool {
        match &self.semver {
            None => true,
            Some(other) => cmp_test(version, &self.operator, other),
        }
    }

    pub fn intersects(&self, comp: &Comparator) -> bool {
        if self.operator.is_empty() {
            if self.value.is_empty() {
                return true;
            }
            return match Range::new(&comp.value) {
                Some(r) => range_test_str(&r, &self.value),
                None => false,
            };
        }
        if comp.operator.is_empty() {
            if comp.value.is_empty() {
                return true;
            }
            return match Range::new(&self.value) {
                Some(r) => match &comp.semver {
                    Some(sv) => range_test_version(&r, sv),
                    None => false,
                },
                None => false,
            };
        }
        if self.value.starts_with("<0.0.0") || comp.value.starts_with("<0.0.0") {
            return false;
        }
        if self.operator.starts_with('>') && comp.operator.starts_with('>') {
            return true;
        }
        if self.operator.starts_with('<') && comp.operator.starts_with('<') {
            return true;
        }
        let ss = match &self.semver {
            Some(s) => s,
            None => return false,
        };
        let cs = match &comp.semver {
            Some(s) => s,
            None => return false,
        };
        if ss.version() == cs.version()
            && self.operator.contains('=')
            && comp.operator.contains('=')
        {
            return true;
        }
        if ss.compare(cs) < 0
            && self.operator.starts_with('>')
            && comp.operator.starts_with('<')
        {
            return true;
        }
        if cs.compare(ss) < 0
            && self.operator.starts_with('<')
            && comp.operator.starts_with('>')
        {
            return true;
        }
        false
    }
}

fn replace_caret(comp: &str) -> String {
    let caps = match RE_CARET.captures(comp) {
        Some(c) => c,
        None => return comp.to_string(),
    };
    let g = |i: usize| caps.get(i).map(|m| m.as_str());
    let m_opt = g(1);
    if is_x(m_opt) {
        return String::new();
    }
    let m = m_opt.unwrap();
    let mm_opt = g(2);
    if is_x(mm_opt) {
        return format!(">={}.0.0 <{}.0.0-0", m, inc_str(m));
    }
    let mm = mm_opt.unwrap();
    let p_opt = g(3);
    if is_x(p_opt) {
        if m == "0" {
            return format!(">={}.{}.0 <{}.{}.0-0", m, mm, m, inc_str(mm));
        }
        return format!(">={}.{}.0 <{}.0.0-0", m, mm, inc_str(m));
    }
    let p = p_opt.unwrap();
    let pr = g(4).unwrap_or("");
    if !pr.is_empty() {
        if m == "0" {
            if mm == "0" {
                return format!(
                    ">={}.{}.{}-{} <{}.{}.{}-0",
                    m,
                    mm,
                    p,
                    pr,
                    m,
                    mm,
                    inc_str(p)
                );
            }
            return format!(
                ">={}.{}.{}-{} <{}.{}.0-0",
                m,
                mm,
                p,
                pr,
                m,
                inc_str(mm)
            );
        }
        return format!(
            ">={}.{}.{}-{} <{}.0.0-0",
            m,
            mm,
            p,
            pr,
            inc_str(m)
        );
    }
    if m == "0" {
        if mm == "0" {
            return format!(">={}.{}.{} <{}.{}.{}-0", m, mm, p, m, mm, inc_str(p));
        }
        return format!(">={}.{}.{} <{}.{}.0-0", m, mm, p, m, inc_str(mm));
    }
    format!(">={}.{}.{} <{}.0.0-0", m, mm, p, inc_str(m))
}

fn replace_tilde(comp: &str) -> String {
    let caps = match RE_TILDE.captures(comp) {
        Some(c) => c,
        None => return comp.to_string(),
    };
    let g = |i: usize| caps.get(i).map(|m| m.as_str());
    let m_opt = g(1);
    if is_x(m_opt) {
        return String::new();
    }
    let m = m_opt.unwrap();
    let mm_opt = g(2);
    if is_x(mm_opt) {
        return format!(">={}.0.0 <{}.0.0-0", m, inc_str(m));
    }
    let mm = mm_opt.unwrap();
    let p_opt = g(3);
    if is_x(p_opt) {
        return format!(">={}.{}.0 <{}.{}.0-0", m, mm, m, inc_str(mm));
    }
    let p = p_opt.unwrap();
    let pr = g(4).unwrap_or("");
    if !pr.is_empty() {
        return format!(
            ">={}.{}.{}-{} <{}.{}.0-0",
            m,
            mm,
            p,
            pr,
            m,
            inc_str(mm)
        );
    }
    format!(">={}.{}.{} <{}.{}.0-0", m, mm, p, m, inc_str(mm))
}

fn invalid_xrange_order(m: Option<&str>, mm: Option<&str>, p: Option<&str>) -> bool {
    (is_x(m) && !is_x(mm))
        || (is_x(mm) && p.map(|s| !s.is_empty()).unwrap_or(false) && !is_x(p))
}

fn replace_xrange(comp: &str) -> String {
    let caps = match RE_XRANGE.captures(comp) {
        Some(c) => c,
        None => return comp.to_string(),
    };
    let g = |i: usize| caps.get(i).map(|m| m.as_str());
    let m_opt = g(2);
    let mm_opt = g(3);
    let p_opt = g(4);
    if invalid_xrange_order(m_opt, mm_opt, p_opt) {
        return comp.to_string();
    }
    let x_m = is_x(m_opt);
    let xm = x_m || is_x(mm_opt);
    let xp = xm || is_x(p_opt);
    let any_x = xp;
    let mut gtlt = g(1).unwrap_or("").to_string();
    if gtlt == "=" && any_x {
        gtlt = String::new();
    }
    if x_m {
        if gtlt == ">" || gtlt == "<" {
            return "<0.0.0-0".to_string();
        }
        return "*".to_string();
    }
    let mut m = m_opt.unwrap().to_string();
    let mut mm = mm_opt.unwrap_or("").to_string();
    if !gtlt.is_empty() && any_x {
        if xm {
            mm = "0".to_string();
        }
        let mut p = "0".to_string();
        if gtlt == ">" {
            gtlt = ">=".to_string();
            if xm {
                m = inc_str(&m);
                mm = "0".to_string();
                p = "0".to_string();
            } else {
                mm = inc_str(&mm);
                p = "0".to_string();
            }
        } else if gtlt == "<=" {
            gtlt = "<".to_string();
            if xm {
                m = inc_str(&m);
            } else {
                mm = inc_str(&mm);
            }
        }
        let pr = if gtlt == "<" { "-0" } else { "" };
        return format!("{}{}.{}.{}{}", gtlt, m, mm, p, pr);
    }
    if xm {
        return format!(">={}.0.0 <{}.0.0-0", m, inc_str(&m));
    }
    if xp {
        return format!(">={}.{}.0 <{}.{}.0-0", m, mm, m, inc_str(&mm));
    }
    comp.to_string()
}

fn hyphen_replace(caps: &regex::Captures) -> String {
    let g = |i: usize| caps.get(i).map(|m| m.as_str());
    let from_part = g(1).unwrap_or("");
    let fm = g(2);
    let fmm = g(3);
    let fp = g(4);
    let fpr = g(5).unwrap_or("");
    let to_part = g(7).unwrap_or("");
    let tm = g(8);
    let tmm = g(9);
    let tp = g(10);
    let tpr = g(11).unwrap_or("");
    let from_str = if is_x(fm) {
        String::new()
    } else if is_x(fmm) {
        format!(">={}.0.0", fm.unwrap())
    } else if is_x(fp) {
        format!(">={}.{}.0", fm.unwrap(), fmm.unwrap())
    } else if !fpr.is_empty() {
        format!(">={}", from_part)
    } else {
        format!(">={}", from_part)
    };
    let to_str = if is_x(tm) {
        String::new()
    } else if is_x(tmm) {
        format!("<{}.0.0-0", inc_str(tm.unwrap()))
    } else if is_x(tp) {
        format!("<{}.{}.0-0", tm.unwrap(), inc_str(tmm.unwrap()))
    } else if !tpr.is_empty() {
        format!(
            "<={}.{}.{}-{}",
            tm.unwrap(),
            tmm.unwrap(),
            tp.unwrap(),
            tpr
        )
    } else {
        format!("<={}", to_part)
    };
    py_strip(&format!("{} {}", from_str, to_str)).to_string()
}

fn parse_comparator_token(comp: &str) -> String {
    let mut c = RE_BUILD.replace(comp, "").into_owned();
    let reps: Vec<String> = py_split_ws(py_strip(&c))
        .into_iter()
        .map(replace_caret)
        .collect();
    c = reps.join(" ");
    let reps: Vec<String> = py_split_ws(py_strip(&c))
        .into_iter()
        .map(replace_tilde)
        .collect();
    c = reps.join(" ");
    let reps: Vec<String> = py_split_ws(&c)
        .into_iter()
        .map(replace_xrange)
        .collect();
    c = reps.join(" ");
    let stripped = py_strip(&c);
    RE_STAR.replace(stripped, "").into_owned()
}

fn js_split_ws(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    RE_SPACE.split(text).map(|s| s.to_string()).collect()
}

fn is_null_set(comp: &Comparator) -> bool {
    comp.value == "<0.0.0-0"
}

#[derive(Clone, Debug)]
pub struct Range {
    pub set: Vec<Vec<Comparator>>,
}

impl Range {
    pub fn new(range_str: &str) -> Option<Range> {
        let stripped = py_strip(range_str);
        let raw = RE_SPACE.replace_all(stripped, " ").into_owned();
        let mut parsed: Vec<Vec<Comparator>> = Vec::new();
        for part in raw.split("||") {
            parsed.push(Range::parse_range(py_strip(part))?);
        }
        let mut set: Vec<Vec<Comparator>> = parsed.into_iter().filter(|c| !c.is_empty()).collect();
        if set.is_empty() {
            return None;
        }
        if set.len() > 1 {
            let first = set[0].clone();
            set = set
                .into_iter()
                .filter(|comps| !is_null_set(&comps[0]))
                .collect();
            if set.is_empty() {
                set = vec![first];
            } else if set.len() > 1 {
                for comps in &set {
                    if comps.len() == 1 && comps[0].value.is_empty() {
                        set = vec![comps.clone()];
                        break;
                    }
                }
            }
        }
        Some(Range { set })
    }

    fn parse_range(range_str_in: &str) -> Option<Vec<Comparator>> {
        let mut range_str = RE_BUILD.replace_all(range_str_in, "").into_owned();
        if let Some(caps) = RE_HYPHENRANGE.captures(&range_str) {
            let m = caps.get(0).unwrap();
            let rep = hyphen_replace(&caps);
            range_str = format!("{}{}{}", &range_str[..m.start()], rep, &range_str[m.end()..]);
        }
        range_str = RE_COMPARATORTRIM
            .replace_all(&range_str, |caps: &regex::Captures| {
                format!(
                    "{}{}{}",
                    caps.get(1).map(|m| m.as_str()).unwrap_or(""),
                    caps.get(2).map(|m| m.as_str()).unwrap_or(""),
                    caps.get(3).map(|m| m.as_str()).unwrap_or("")
                )
            })
            .into_owned();
        range_str = RE_TILDETRIM
            .replace_all(&range_str, |caps: &regex::Captures| {
                format!("{}~", caps.get(1).map(|m| m.as_str()).unwrap_or(""))
            })
            .into_owned();
        range_str = RE_CARETTRIM
            .replace_all(&range_str, |caps: &regex::Captures| {
                format!("{}^", caps.get(1).map(|m| m.as_str()).unwrap_or(""))
            })
            .into_owned();
        let tokens: Vec<String> = range_str.split(' ').map(parse_comparator_token).collect();
        let joined = tokens.join(" ");
        let mut parts: Vec<String> = js_split_ws(&joined);
        for p in parts.iter_mut() {
            *p = RE_GTE0.replace(p, "").into_owned();
        }
        let mut range_map: Vec<(String, Comparator)> = Vec::new();
        for part in parts {
            let comp = Comparator::new(&part)?;
            if is_null_set(&comp) {
                return Some(vec![comp]);
            }
            if !range_map.iter().any(|(k, _)| *k == comp.value) {
                range_map.push((comp.value.clone(), comp));
            }
        }
        if range_map.len() > 1 && range_map.iter().any(|(k, _)| k.is_empty()) {
            range_map.retain(|(k, _)| !k.is_empty());
        }
        Some(range_map.into_iter().map(|(_, c)| c).collect())
    }

    pub fn version(&self) -> String {
        let mut formatted = String::new();
        for (i, comps) in self.set.iter().enumerate() {
            if i > 0 {
                formatted.push_str("||");
            }
            let parts: Vec<&str> = comps.iter().map(|c| py_strip(&c.value)).collect();
            formatted.push_str(&parts.join(" "));
        }
        formatted
    }

    pub fn test_semver(&self, version: &SemVer) -> bool {
        for comps in &self.set {
            if test_set(comps, version) {
                return true;
            }
        }
        false
    }

    pub fn intersects(&self, other: &Range) -> bool {
        for this_comps in &self.set {
            if !is_satisfiable(this_comps) {
                continue;
            }
            for range_comps in &other.set {
                if !is_satisfiable(range_comps) {
                    continue;
                }
                let mut all = true;
                for tc in this_comps {
                    for rc in range_comps {
                        if !tc.intersects(rc) {
                            all = false;
                            break;
                        }
                    }
                    if !all {
                        break;
                    }
                }
                if all {
                    return true;
                }
            }
        }
        false
    }
}

fn range_test_version(r: &Range, version: &SemVer) -> bool {
    r.test_semver(version)
}

fn range_test_str(r: &Range, version: &str) -> bool {
    if version.is_empty() {
        return false;
    }
    match SemVer::new(version) {
        Some(sv) => range_test_version(r, &sv),
        None => false,
    }
}

fn is_satisfiable(comparators: &[Comparator]) -> bool {
    let mut remaining: Vec<&Comparator> = comparators.iter().collect();
    let mut test_comp = match remaining.pop() {
        Some(c) => c,
        None => return true,
    };
    let mut result = true;
    while result && !remaining.is_empty() {
        result = remaining.iter().all(|other| test_comp.intersects(other));
        test_comp = match remaining.pop() {
            Some(c) => c,
            None => break,
        };
    }
    result
}

fn test_set(comps: &[Comparator], version: &SemVer) -> bool {
    for comp in comps {
        if !comp.test_semver(version) {
            return false;
        }
    }
    if !version.prerelease.is_empty() {
        for comp in comps {
            let allowed = match &comp.semver {
                Some(s) => s,
                None => continue,
            };
            if !allowed.prerelease.is_empty()
                && allowed.major == version.major
                && allowed.minor == version.minor
                && allowed.patch == version.patch
            {
                return true;
            }
        }
        return false;
    }
    true
}

pub fn valid_range(range_str: &str) -> Option<String> {
    match Range::new(range_str) {
        Some(r) => {
            let v = r.version();
            Some(if v.is_empty() { "*".to_string() } else { v })
        }
        None => None,
    }
}

pub fn satisfies(version: Option<&str>, range_str: &str) -> bool {
    let rng = match Range::new(range_str) {
        Some(r) => r,
        None => return false,
    };
    match version {
        None => false,
        Some(v) => match SemVer::new(v) {
            Some(sv) => range_test_version(&rng, &sv),
            None => false,
        },
    }
}

pub fn intersects(a: &str, b: &str) -> bool {
    match (Range::new(a), Range::new(b)) {
        (Some(ra), Some(rb)) => ra.intersects(&rb),
        _ => false,
    }
}

pub fn subset(sub: &str, dom: &str) -> Result<bool, ()> {
    if sub == dom {
        return Ok(true);
    }
    let sub_range = Range::new(sub).ok_or(())?;
    let dom_range = Range::new(dom).ok_or(())?;
    let mut saw_non_null = false;
    for simple_sub in &sub_range.set {
        let mut covered = false;
        for simple_dom in &dom_range.set {
            let is_sub = simple_subset(simple_sub, simple_dom);
            if is_sub.is_some() {
                saw_non_null = true;
            }
            if is_sub == Some(true) {
                covered = true;
                break;
            }
        }
        if !covered {
            if saw_non_null {
                return Ok(false);
            }
            continue;
        }
    }
    Ok(true)
}

fn minimum_version() -> Vec<Comparator> {
    vec![Comparator::new(">=0.0.0").unwrap()]
}

fn comparator_any(c: &Comparator) -> bool {
    c.semver.is_none()
}

fn higher_gt<'a>(a: Option<&'a Comparator>, b: &'a Comparator) -> &'a Comparator {
    let a = match a {
        Some(x) => x,
        None => return b,
    };
    let c = a
        .semver
        .as_ref()
        .unwrap()
        .compare(b.semver.as_ref().unwrap());
    if c > 0 {
        return a;
    }
    if c < 0 {
        return b;
    }
    if b.operator == ">" && a.operator == ">=" {
        return b;
    }
    a
}

fn lower_lt<'a>(a: Option<&'a Comparator>, b: &'a Comparator) -> &'a Comparator {
    let a = match a {
        Some(x) => x,
        None => return b,
    };
    let c = a
        .semver
        .as_ref()
        .unwrap()
        .compare(b.semver.as_ref().unwrap());
    if c < 0 {
        return a;
    }
    if c > 0 {
        return b;
    }
    if b.operator == "<" && a.operator == "<=" {
        return b;
    }
    a
}

fn simple_subset(sub_in: &[Comparator], dom_in: &[Comparator]) -> Option<bool> {
    let sub_owned: Option<Vec<Comparator>> = if sub_in.len() == 1 && comparator_any(&sub_in[0]) {
        if dom_in.len() == 1 && comparator_any(&dom_in[0]) {
            return Some(true);
        }
        Some(minimum_version())
    } else {
        None
    };
    let dom_owned: Option<Vec<Comparator>> =
        if dom_in.len() == 1 && comparator_any(&dom_in[0]) {
            Some(minimum_version())
        } else {
            None
        };
    let sub: &[Comparator] = sub_owned.as_deref().unwrap_or(sub_in);
    let dom: &[Comparator] = dom_owned.as_deref().unwrap_or(dom_in);
    let mut eq_set: Vec<&SemVer> = Vec::new();
    let mut gt: Option<&Comparator> = None;
    let mut lt: Option<&Comparator> = None;
    for comp in sub {
        if comp.operator == ">" || comp.operator == ">=" {
            gt = Some(higher_gt(gt, comp));
        } else if comp.operator == "<" || comp.operator == "<=" {
            lt = Some(lower_lt(lt, comp));
        } else {
            eq_set.push(comp.semver.as_ref()?);
        }
    }
    if eq_set.len() > 1 {
        return None;
    }
    let mut gtlt_comp = 0i32;
    if let (Some(g), Some(l)) = (gt, lt) {
        gtlt_comp = g
            .semver
            .as_ref()
            .unwrap()
            .compare(l.semver.as_ref().unwrap());
        if gtlt_comp > 0 {
            return None;
        }
        if gtlt_comp == 0 && (g.operator != ">=" || l.operator != "<=") {
            return None;
        }
    }
    for eq in &eq_set {
        let eqv = eq.version();
        if let Some(g) = gt {
            if !satisfies(Some(&eqv), &g.value) {
                return None;
            }
        }
        if let Some(l) = lt {
            if !satisfies(Some(&eqv), &l.value) {
                return None;
            }
        }
        for comp in dom {
            if !satisfies(Some(&eqv), &comp.value) {
                return Some(false);
            }
        }
        return Some(true);
    }
    let mut has_dom_lt = false;
    let mut has_dom_gt = false;
    let mut need_dom_lt_pre: Option<&SemVer> = match lt {
        Some(l) => match &l.semver {
            Some(s) if !s.prerelease.is_empty() => Some(s),
            _ => None,
        },
        None => None,
    };
    let mut need_dom_gt_pre: Option<&SemVer> = match gt {
        Some(g) => match &g.semver {
            Some(s) if !s.prerelease.is_empty() => Some(s),
            _ => None,
        },
        None => None,
    };
    if let Some(p) = need_dom_lt_pre {
        if p.prerelease.len() == 1
            && lt.unwrap().operator == "<"
            && matches!(&p.prerelease[0], PreId::Num(n) if n.is_zero())
        {
            need_dom_lt_pre = None;
        }
    }
    for comp in dom {
        has_dom_gt = has_dom_gt || comp.operator == ">" || comp.operator == ">=";
        has_dom_lt = has_dom_lt || comp.operator == "<" || comp.operator == "<=";
        if let Some(g) = gt {
            if let Some(need) = need_dom_gt_pre {
                if let Some(cs) = &comp.semver {
                    if !cs.prerelease.is_empty()
                        && cs.major == need.major
                        && cs.minor == need.minor
                        && cs.patch == need.patch
                    {
                        need_dom_gt_pre = None;
                    }
                }
            }
            if comp.operator == ">" || comp.operator == ">=" {
                let c = g
                    .semver
                    .as_ref()
                    .unwrap()
                    .compare(comp.semver.as_ref().unwrap());
                if c < 0 || (c == 0 && comp.operator == ">" && g.operator == ">=") {
                    return Some(false);
                }
            } else if g.operator == ">=" && !comp.test_semver(g.semver.as_ref().unwrap()) {
                return Some(false);
            }
        }
        if let Some(l) = lt {
            if let Some(need) = need_dom_lt_pre {
                if let Some(cs) = &comp.semver {
                    if !cs.prerelease.is_empty()
                        && cs.major == need.major
                        && cs.minor == need.minor
                        && cs.patch == need.patch
                    {
                        need_dom_lt_pre = None;
                    }
                }
            }
            if comp.operator == "<" || comp.operator == "<=" {
                let c = l
                    .semver
                    .as_ref()
                    .unwrap()
                    .compare(comp.semver.as_ref().unwrap());
                if c > 0 || (c == 0 && comp.operator == "<" && l.operator == "<=") {
                    return Some(false);
                }
            } else if l.operator == "<=" && !comp.test_semver(l.semver.as_ref().unwrap()) {
                return Some(false);
            }
        }
        if comp.operator.is_empty()
            && (lt.is_some() || gt.is_some())
            && gtlt_comp != 0
        {
            return Some(false);
        }
    }
    if gt.is_some() && has_dom_lt && lt.is_none() && gtlt_comp != 0 {
        return Some(false);
    }
    if lt.is_some() && has_dom_gt && gt.is_none() && gtlt_comp != 0 {
        return Some(false);
    }
    if need_dom_gt_pre.is_some() || need_dom_lt_pre.is_some() {
        return Some(false);
    }
    Some(true)
}
