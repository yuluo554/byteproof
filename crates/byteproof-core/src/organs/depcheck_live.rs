//! Organ depcheck-live: installed-dependency reference resolution ledger.
//!
//! 1:1 port of src/byteproof/auditors/depcheck_live/{spec,resolve,check,scan,drift,api,paths}.py.
//! Node exports resolution semantics, lexical reference extraction, static export
//! surface reading and per-point version behaviour drift.

use crate::records::{rec, ERROR, INFO};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::ledger::Record;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

// ------------------------------------------------------------------ spec
const MODES: [&str; 2] = ["check", "drift"];
const DEFAULT_MODE: &str = "check";

const ST_RESOLVED: &str = "RESOLVED";
const ST_MISSING_EXPORT: &str = "MISSING-EXPORT";
const ST_ESM_CJS_MISMATCH: &str = "ESM-CJS-MISMATCH";
const ST_NOT_EXPORTED_SUBPATH: &str = "NOT-EXPORTED-SUBPATH";
const ST_AMBIGUOUS: &str = "AMBIGUOUS";
const NO_BASELINE: &str = "NO-BASELINE";
const DRIFT: &str = "VERSION-BEHAVIOR-DRIFT";
const PROBLEM_STATUSES: [&str; 3] = [
    ST_MISSING_EXPORT,
    ST_ESM_CJS_MISMATCH,
    ST_NOT_EXPORTED_SUBPATH,
];
const UNPARSEABLE: &str = "UNPARSEABLE";
const LARGE_FILE_DOWNGRADED: &str = "LARGE_FILE_DOWNGRADED";
const EXPORTS_KEYS_LIMIT: usize = 4096;
const SOURCE_FILE_BYTES: i64 = 524288;

const COND_IMPORT: [&str; 4] = ["node", "import", "module-sync", "node-addons"];
const COND_REQUIRE: [&str; 4] = ["node", "require", "module-sync", "node-addons"];

// ------------------------------------------------------------------ python helpers
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn chars_of(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn substr(c: &[char], a: usize, b: usize) -> String {
    let mut s = String::new();
    s.extend(c[a..b].iter());
    s
}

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
        JsonValue::Str(s) => {
            let t = py_strip(s);
            t.parse::<i64>().map_err(|_| {
                OrganError::value_error(format!(
                    "invalid literal for int() with base 10: {}",
                    py_repr_str(s)
                ))
            })
        }
        other => Err(OrganError::input(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                other.type_name()
            ),
        )),
    }
}

// ------------------------------------------------------------------ mini regex engine
// Mirrors the subset of Python re semantics used by the legacy scan/check modules
// (char classes, groups, alternation, greedy/lazy quantifiers, backrefs, anchors,
// \b, \Z, MULTILINE ^/$).

fn is_re_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{0b}' | '\u{0c}' | '\u{1c}'..='\u{1f}')
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(Clone, Debug)]
enum RItem {
    Ch(char),
    Range(char, char),
    Digit,
    NotDigit,
    Space,
    NotSpace,
    Word,
    NotWord,
}

#[derive(Clone, Debug)]
struct RClass {
    negated: bool,
    items: Vec<RItem>,
}

impl RClass {
    fn matches(&self, ch: char) -> bool {
        let mut hit = false;
        for it in self.items.iter() {
            let m = match it {
                RItem::Ch(c) => ch == *c,
                RItem::Range(a, b) => ch >= *a && ch <= *b,
                RItem::Digit => ch.is_ascii_digit(),
                RItem::NotDigit => !ch.is_ascii_digit(),
                RItem::Space => is_re_space(ch),
                RItem::NotSpace => !is_re_space(ch),
                RItem::Word => is_word(ch),
                RItem::NotWord => !is_word(ch),
            };
            if m {
                hit = true;
                break;
            }
        }
        if self.negated {
            !hit
        } else {
            hit
        }
    }
}

#[derive(Clone, Debug)]
enum RNode {
    Empty,
    Char(char),
    Any,
    Class(RClass),
    Seq(Vec<RNode>),
    Alt(Vec<RNode>),
    Rep(Box<RNode>, usize, Option<usize>, bool),
    Group(usize, Box<RNode>),
    BackRef(usize),
    Start,
    End,
    EndZ,
    WordB,
    NotWordB,
}

struct RParser {
    p: Vec<char>,
    i: usize,
    groups: usize,
}

impl RParser {
    fn new(pat: &str) -> RParser {
        RParser {
            p: pat.chars().collect(),
            i: 0,
            groups: 0,
        }
    }
    fn peek(&self) -> Option<char> {
        self.p.get(self.i).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.i += 1;
        }
        c
    }
    fn parse_alt(&mut self) -> RNode {
        let mut alts = vec![self.parse_seq()];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.parse_seq());
        }
        if alts.len() == 1 {
            alts.pop().unwrap()
        } else {
            RNode::Alt(alts)
        }
    }
    fn parse_seq(&mut self) -> RNode {
        let mut items: Vec<RNode> = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            items.push(self.parse_rep());
        }
        match items.len() {
            0 => RNode::Empty,
            1 => items.pop().unwrap(),
            _ => RNode::Seq(items),
        }
    }
    fn take_lazy(&mut self) -> bool {
        if self.peek() == Some('?') {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn parse_rep(&mut self) -> RNode {
        let mut node = self.parse_atom();
        loop {
            match self.peek() {
                Some('*') => {
                    self.i += 1;
                    let lz = self.take_lazy();
                    node = RNode::Rep(Box::new(node), 0, None, lz);
                }
                Some('+') => {
                    self.i += 1;
                    let lz = self.take_lazy();
                    node = RNode::Rep(Box::new(node), 1, None, lz);
                }
                Some('?') => {
                    self.i += 1;
                    let lz = self.take_lazy();
                    node = RNode::Rep(Box::new(node), 0, Some(1), lz);
                }
                Some('{') => {
                    let save = self.i;
                    self.i += 1;
                    let mut m = String::new();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            m.push(c);
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                    if m.is_empty() {
                        self.i = save;
                        break;
                    }
                    let min: usize = m.parse().unwrap_or(0);
                    let mut max: Option<usize> = Some(min);
                    if self.peek() == Some(',') {
                        self.i += 1;
                        let mut n = String::new();
                        while let Some(c) = self.peek() {
                            if c.is_ascii_digit() {
                                n.push(c);
                                self.i += 1;
                            } else {
                                break;
                            }
                        }
                        max = if n.is_empty() { None } else { n.parse().ok() };
                    }
                    if self.peek() != Some('}') {
                        self.i = save;
                        break;
                    }
                    self.i += 1;
                    let lz = self.take_lazy();
                    node = RNode::Rep(Box::new(node), min, max, lz);
                }
                _ => break,
            }
        }
        node
    }
    fn parse_atom(&mut self) -> RNode {
        match self.bump() {
            None => RNode::Empty,
            Some('(') => {
                let capturing =
                    if self.peek() == Some('?') && self.p.get(self.i + 1).copied() == Some(':') {
                        self.i += 2;
                        false
                    } else {
                        true
                    };
                let idx = if capturing {
                    self.groups += 1;
                    self.groups
                } else {
                    0
                };
                let inner = self.parse_alt();
                if self.peek() == Some(')') {
                    self.i += 1;
                }
                if capturing {
                    RNode::Group(idx, Box::new(inner))
                } else {
                    inner
                }
            }
            Some('[') => RNode::Class(self.parse_class()),
            Some('\\') => self.parse_escape(),
            Some('.') => RNode::Any,
            Some('^') => RNode::Start,
            Some('$') => RNode::End,
            Some(c) => RNode::Char(c),
        }
    }
    fn parse_escape(&mut self) -> RNode {
        match self.bump() {
            None => RNode::Char('\\'),
            Some('s') => RNode::Class(RClass {
                negated: false,
                items: vec![RItem::Space],
            }),
            Some('S') => RNode::Class(RClass {
                negated: true,
                items: vec![RItem::Space],
            }),
            Some('d') => RNode::Class(RClass {
                negated: false,
                items: vec![RItem::Digit],
            }),
            Some('D') => RNode::Class(RClass {
                negated: true,
                items: vec![RItem::Digit],
            }),
            Some('w') => RNode::Class(RClass {
                negated: false,
                items: vec![RItem::Word],
            }),
            Some('W') => RNode::Class(RClass {
                negated: true,
                items: vec![RItem::Word],
            }),
            Some('b') => RNode::WordB,
            Some('B') => RNode::NotWordB,
            Some('Z') => RNode::EndZ,
            Some('n') => RNode::Char('\n'),
            Some('t') => RNode::Char('\t'),
            Some('r') => RNode::Char('\r'),
            Some(c) if c.is_ascii_digit() => RNode::BackRef(c.to_digit(10).unwrap_or(0) as usize),
            Some(c) => RNode::Char(c),
        }
    }
    fn parse_class(&mut self) -> RClass {
        let mut negated = false;
        if self.peek() == Some('^') {
            negated = true;
            self.i += 1;
        }
        let mut items: Vec<RItem> = Vec::new();
        let mut first = true;
        while let Some(c) = self.peek() {
            if c == ']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            let atom = if c == '\\' {
                self.i += 1;
                match self.bump() {
                    Some('s') => Some(RItem::Space),
                    Some('S') => Some(RItem::NotSpace),
                    Some('d') => Some(RItem::Digit),
                    Some('D') => Some(RItem::NotDigit),
                    Some('w') => Some(RItem::Word),
                    Some('W') => Some(RItem::NotWord),
                    Some('n') => Some(RItem::Ch('\n')),
                    Some('t') => Some(RItem::Ch('\t')),
                    Some('r') => Some(RItem::Ch('\r')),
                    Some(x) => Some(RItem::Ch(x)),
                    None => None,
                }
            } else {
                self.i += 1;
                Some(RItem::Ch(c))
            };
            let atom = match atom {
                Some(a) => a,
                None => break,
            };
            match atom {
                RItem::Ch(start) => {
                    if self.peek() == Some('-')
                        && self.p.get(self.i + 1).map(|c| *c != ']').unwrap_or(false)
                    {
                        self.i += 1;
                        let endc = if self.peek() == Some('\\') {
                            self.i += 1;
                            self.bump().unwrap_or('-')
                        } else {
                            self.bump().unwrap_or('-')
                        };
                        items.push(RItem::Range(start, endc));
                    } else {
                        items.push(RItem::Ch(start));
                    }
                }
                other => items.push(other),
            }
        }
        RClass { negated, items }
    }
}

type Caps = Vec<Option<(usize, usize)>>;

#[derive(Clone, Debug)]
struct RMatch {
    start: usize,
    end: usize,
    spans: Vec<Option<(usize, usize)>>,
}

impl RMatch {
    fn group_span(&self, i: usize) -> Option<(usize, usize)> {
        self.spans.get(i).and_then(|x| *x)
    }
}

fn gstr(c: &[char], m: &RMatch, i: usize) -> Option<String> {
    m.group_span(i).map(|(a, b)| substr(c, a, b))
}

struct Regex {
    node: RNode,
    n_groups: usize,
    multiline: bool,
}

impl Regex {
    fn new(pat: &str, multiline: bool) -> Regex {
        let mut p = RParser::new(pat);
        let node = p.parse_alt();
        Regex {
            node,
            n_groups: p.groups,
            multiline,
        }
    }

    fn m(
        &self,
        node: &RNode,
        c: &[char],
        pos: usize,
        caps: &mut Caps,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        match node {
            RNode::Empty => k(pos, caps),
            RNode::Char(ch) => {
                if pos < c.len() && c[pos] == *ch {
                    k(pos + 1, caps)
                } else {
                    false
                }
            }
            RNode::Any => {
                if pos < c.len() && c[pos] != '\n' {
                    k(pos + 1, caps)
                } else {
                    false
                }
            }
            RNode::Class(cl) => {
                if pos < c.len() && cl.matches(c[pos]) {
                    k(pos + 1, caps)
                } else {
                    false
                }
            }
            RNode::Start => {
                if pos == 0 || (self.multiline && c[pos - 1] == '\n') {
                    k(pos, caps)
                } else {
                    false
                }
            }
            RNode::End => {
                let ok = if self.multiline {
                    pos == c.len() || c[pos] == '\n'
                } else {
                    pos == c.len() || (pos + 1 == c.len() && c[pos] == '\n')
                };
                if ok {
                    k(pos, caps)
                } else {
                    false
                }
            }
            RNode::EndZ => {
                if pos == c.len() {
                    k(pos, caps)
                } else {
                    false
                }
            }
            RNode::WordB => {
                let left = pos > 0 && is_word(c[pos - 1]);
                let right = pos < c.len() && is_word(c[pos]);
                if left != right {
                    k(pos, caps)
                } else {
                    false
                }
            }
            RNode::NotWordB => {
                let left = pos > 0 && is_word(c[pos - 1]);
                let right = pos < c.len() && is_word(c[pos]);
                if left == right {
                    k(pos, caps)
                } else {
                    false
                }
            }
            RNode::Seq(items) => self.m_seq(items, 0, c, pos, caps, k),
            RNode::Alt(alts) => {
                for a in alts.iter() {
                    if self.m(a, c, pos, caps, k) {
                        return true;
                    }
                }
                false
            }
            RNode::Group(idx, inner) => {
                let gi = *idx;
                let p0 = pos;
                let mut cont = |p: usize, caps2: &mut Caps| -> bool {
                    let saved = caps2[gi];
                    caps2[gi] = Some((p0, p));
                    if k(p, caps2) {
                        true
                    } else {
                        caps2[gi] = saved;
                        false
                    }
                };
                self.m(inner, c, pos, caps, &mut cont)
            }
            RNode::BackRef(n) => match caps.get(*n).and_then(|x| *x) {
                Some((gs, ge)) => {
                    let seg = &c[gs..ge];
                    if c.len() >= pos + seg.len() && &c[pos..pos + seg.len()] == seg {
                        k(pos + seg.len(), caps)
                    } else {
                        false
                    }
                }
                None => false,
            },
            RNode::Rep(inner, min, max, lazy) => {
                self.m_repeat(inner, 0, *min, *max, *lazy, c, pos, caps, k)
            }
        }
    }

    fn m_seq(
        &self,
        items: &[RNode],
        idx: usize,
        c: &[char],
        pos: usize,
        caps: &mut Caps,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        if idx == items.len() {
            return k(pos, caps);
        }
        let mut cont = |p: usize, caps2: &mut Caps| self.m_seq(items, idx + 1, c, p, caps2, k);
        self.m(&items[idx], c, pos, caps, &mut cont)
    }

    #[allow(clippy::too_many_arguments)]
    fn m_repeat(
        &self,
        node: &RNode,
        count: usize,
        min: usize,
        max: Option<usize>,
        lazy: bool,
        c: &[char],
        pos: usize,
        caps: &mut Caps,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let can_more = match max {
            Some(mx) => count < mx,
            None => true,
        };
        if count < min {
            let mut cont = |p: usize, caps2: &mut Caps| {
                self.m_repeat(node, count + 1, min, max, lazy, c, p, caps2, k)
            };
            return self.m(node, c, pos, caps, &mut cont);
        }
        if lazy {
            if k(pos, caps) {
                return true;
            }
            if can_more {
                let mut cont = |p: usize, caps2: &mut Caps| {
                    if p == pos {
                        return false;
                    }
                    self.m_repeat(node, count + 1, min, max, lazy, c, p, caps2, k)
                };
                return self.m(node, c, pos, caps, &mut cont);
            }
            false
        } else {
            if can_more {
                let mut cont = |p: usize, caps2: &mut Caps| {
                    if p == pos {
                        return false;
                    }
                    self.m_repeat(node, count + 1, min, max, lazy, c, p, caps2, k)
                };
                if self.m(node, c, pos, caps, &mut cont) {
                    return true;
                }
            }
            k(pos, caps)
        }
    }

    fn match_from(&self, c: &[char], start: usize) -> Option<RMatch> {
        let mut caps: Caps = vec![None; self.n_groups + 1];
        let mut end: Option<usize> = None;
        let ok = {
            let mut k = |p: usize, _caps: &mut Caps| {
                end = Some(p);
                true
            };
            self.m(&self.node, c, start, &mut caps, &mut k)
        };
        if ok {
            caps[0] = Some((start, end.unwrap_or(start)));
            let (s, e) = caps[0].unwrap();
            Some(RMatch {
                start: s,
                end: e,
                spans: caps,
            })
        } else {
            None
        }
    }

    fn find_from(&self, c: &[char], from: usize) -> Option<RMatch> {
        for s in from..=c.len() {
            if let Some(m) = self.match_from(c, s) {
                return Some(m);
            }
        }
        None
    }

    fn search(&self, s: &str) -> Option<RMatch> {
        let c = chars_of(s);
        self.find_from(&c, 0)
    }

    fn match_start(&self, s: &str) -> Option<RMatch> {
        let c = chars_of(s);
        self.match_from(&c, 0)
    }

    fn fullmatch(&self, s: &str) -> Option<RMatch> {
        let c = chars_of(s);
        match self.match_from(&c, 0) {
            Some(m) => {
                if m.end == c.len() {
                    Some(m)
                } else {
                    None
                }
            }
            None => None,
        }
    }

    fn finditer_chars(&self, c: &[char]) -> Vec<RMatch> {
        let mut out: Vec<RMatch> = Vec::new();
        let mut pos = 0usize;
        while pos <= c.len() {
            match self.find_from(c, pos) {
                Some(m) => {
                    let ms = m.start;
                    let me = m.end;
                    out.push(m);
                    if me == ms {
                        pos = ms + 1;
                    } else {
                        pos = me;
                    }
                }
                None => break,
            }
        }
        out
    }

    fn split(&self, s: &str) -> Vec<String> {
        let c = chars_of(s);
        let mut out: Vec<String> = Vec::new();
        let mut last = 0usize;
        for m in self.finditer_chars(&c) {
            out.push(substr(&c, last, m.start));
            last = m.end;
        }
        out.push(substr(&c, last, c.len()));
        out
    }

    fn sub_first(&self, s: &str, repl: &str) -> String {
        let c = chars_of(s);
        match self.find_from(&c, 0) {
            Some(m) => {
                let mut out = substr(&c, 0, m.start);
                out.push_str(repl);
                out.push_str(&substr(&c, m.end, c.len()));
                out
            }
            None => s.to_string(),
        }
    }
}

fn re_of(cell: &'static OnceLock<Regex>, pat: &'static str, multiline: bool) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat, multiline))
}

// ------------------------------------------------------------------ resolve (exports index)
#[derive(Clone, Debug)]
struct ExportsIndex {
    entries: Vec<(String, JsonValue)>,
    unparseable: bool,
    #[allow(dead_code)]
    ignored: Vec<String>,
}

impl ExportsIndex {
    fn empty() -> ExportsIndex {
        ExportsIndex {
            entries: Vec::new(),
            unparseable: false,
            ignored: Vec::new(),
        }
    }
}

fn is_object(v: &JsonValue) -> bool {
    v.as_object().is_some()
}

/// build_exports_index: normalize `exports` into a subpath map.
fn build_exports_index(field: &JsonValue) -> ExportsIndex {
    match field {
        JsonValue::Str(_) | JsonValue::Array(_) => ExportsIndex {
            entries: vec![(".".to_string(), field.clone())],
            unparseable: false,
            ignored: Vec::new(),
        },
        JsonValue::Object(pairs) => {
            if pairs.len() > EXPORTS_KEYS_LIMIT {
                return ExportsIndex {
                    entries: Vec::new(),
                    unparseable: true,
                    ignored: Vec::new(),
                };
            }
            let subpath_keys: Vec<&String> = pairs
                .iter()
                .filter(|(k, _)| k == "." || k.starts_with("./"))
                .map(|(k, _)| k)
                .collect();
            let condition_keys: Vec<&String> = pairs
                .iter()
                .filter(|(k, _)| k != "." && !k.starts_with("./"))
                .map(|(k, _)| k)
                .collect();
            if !subpath_keys.is_empty() && !condition_keys.is_empty() {
                return ExportsIndex {
                    entries: Vec::new(),
                    unparseable: true,
                    ignored: Vec::new(),
                };
            }
            if subpath_keys.is_empty() {
                return ExportsIndex {
                    entries: vec![(".".to_string(), field.clone())],
                    unparseable: false,
                    ignored: Vec::new(),
                };
            }
            let mut entries: Vec<(String, JsonValue)> = Vec::new();
            let mut ignored: Vec<String> = Vec::new();
            for (key, value) in pairs.iter() {
                if key.ends_with('/') || key.matches('*').count() > 1 {
                    ignored.push(key.clone());
                    continue;
                }
                entries.push((key.clone(), value.clone()));
            }
            ExportsIndex {
                entries,
                unparseable: false,
                ignored,
            }
        }
        _ => ExportsIndex {
            entries: Vec::new(),
            unparseable: true,
            ignored: Vec::new(),
        },
    }
}

#[derive(Clone, Debug)]
struct SubMatch {
    kind: &'static str,
    value: Option<JsonValue>,
    key: Option<String>,
    #[allow(dead_code)]
    pattern_match: Option<String>,
}

fn sub_none() -> SubMatch {
    SubMatch {
        kind: "none",
        value: None,
        key: None,
        pattern_match: None,
    }
}

/// match_subpath: PACKAGE_IMPORTS_EXPORTS_RESOLVE subpath matching.
fn match_subpath(index: &ExportsIndex, subpath: &str) -> SubMatch {
    if subpath != "." && subpath.ends_with('/') {
        return sub_none();
    }
    for (key, value) in index.entries.iter() {
        if key == subpath && !key.contains('*') {
            return SubMatch {
                kind: "exact",
                value: Some(value.clone()),
                key: Some(key.clone()),
                pattern_match: None,
            };
        }
    }
    let mut expansions: Vec<&(String, JsonValue)> = index
        .entries
        .iter()
        .filter(|(k, _)| k.matches('*').count() == 1)
        .collect();
    expansions.sort_by(|a, b| {
        let sa = a.0.find('*').unwrap_or(0);
        let sb = b.0.find('*').unwrap_or(0);
        let la = a.0.chars().count();
        let lb = b.0.chars().count();
        sb.cmp(&sa).then_with(|| lb.cmp(&la))
    });
    let sub_chars = chars_of(subpath);
    for (key, value) in expansions {
        let key_chars = chars_of(key);
        let star = match key_chars.iter().position(|c| *c == '*') {
            Some(i) => i,
            None => continue,
        };
        let base: Vec<char> = key_chars[..star].to_vec();
        let trailer: Vec<char> = key_chars[star + 1..].to_vec();
        if !sub_chars.starts_with(&base) || sub_chars == base {
            continue;
        }
        if !trailer.is_empty() {
            if !sub_chars.ends_with(&trailer) {
                continue;
            }
            if sub_chars.len() < key_chars.len() {
                continue;
            }
        }
        let pm = substr(&sub_chars, base.len(), sub_chars.len() - trailer.len());
        return SubMatch {
            kind: "pattern",
            value: Some(value.clone()),
            key: Some(key.clone()),
            pattern_match: Some(pm),
        };
    }
    sub_none()
}

/// substitute_wildcard: replace every `*` in a target string with the matched middle.
fn substitute_wildcard(pattern_key: &str, subpath: &str, target: &JsonValue) -> JsonValue {
    let t = match target {
        JsonValue::Str(s) => s,
        _ => return target.clone(),
    };
    let key_chars = chars_of(pattern_key);
    let star = match key_chars.iter().position(|c| *c == '*') {
        Some(i) => i,
        None => return target.clone(),
    };
    let base: Vec<char> = key_chars[..star].to_vec();
    let trailer: Vec<char> = key_chars[star + 1..].to_vec();
    let sub_chars = chars_of(subpath);
    let middle = substr(&sub_chars, base.len(), sub_chars.len() - trailer.len());
    JsonValue::str(t.replace('*', &middle))
}

#[derive(Clone, Debug)]
struct Resolved {
    state: &'static str,
    target: Option<String>,
    #[allow(dead_code)]
    matched_condition: Option<String>,
}

fn res(state: &'static str) -> Resolved {
    Resolved {
        state,
        target: None,
        matched_condition: None,
    }
}

fn resolve_conditional(value: &JsonValue, conditions: &[&str]) -> Resolved {
    walk_target(value, conditions)
}

fn walk_target(value: &JsonValue, conditions: &[&str]) -> Resolved {
    match value {
        JsonValue::Null => res("blocked"),
        JsonValue::Str(s) => {
            if !s.starts_with("./") {
                res("invalid")
            } else {
                Resolved {
                    state: "ok",
                    target: Some(s.clone()),
                    matched_condition: None,
                }
            }
        }
        JsonValue::Array(items) => {
            if items.is_empty() {
                return res("blocked");
            }
            let mut saw_blocked = false;
            for item in items.iter() {
                let r = walk_target(item, conditions);
                if r.state == "ok" {
                    return r;
                }
                if r.state == "blocked" {
                    saw_blocked = true;
                    continue;
                }
            }
            if saw_blocked {
                res("blocked")
            } else {
                res("unmatched")
            }
        }
        JsonValue::Object(pairs) => {
            for (key, v) in pairs.iter() {
                if key != "default" && !conditions.contains(&key.as_str()) {
                    continue;
                }
                let r = walk_target(v, conditions);
                if r.state == "unmatched" {
                    continue;
                }
                return Resolved {
                    state: r.state,
                    target: r.target,
                    matched_condition: Some(key.clone()),
                };
            }
            res("unmatched")
        }
        _ => res("invalid"),
    }
}

fn contains_require(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null | JsonValue::Str(_) => false,
        JsonValue::Array(items) => items.iter().any(contains_require),
        JsonValue::Object(pairs) => {
            for (k, v) in pairs.iter() {
                if k == "require" {
                    return true;
                }
                if contains_require(v) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn has_require_branch(index: &ExportsIndex) -> bool {
    index.entries.iter().any(|(_, v)| contains_require(v))
}

fn json_dumps_str(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn canonicalize(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Str(s) => json_dumps_str(s),
        JsonValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        JsonValue::Int(i) => i.to_string(),
        JsonValue::BigInt(s) => s.clone(),
        JsonValue::Float(f) => organ_core::json::format_float_python(*f),
        JsonValue::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonicalize).collect();
            format!("[{}]", parts.join(","))
        }
        JsonValue::Object(pairs) => {
            let mut keys: Vec<&String> = pairs.iter().map(|(k, _)| k).collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    let v = pairs.iter().find(|(kk, _)| kk == *k).map(|(_, v)| v);
                    let val = match v {
                        Some(x) => canonicalize(x),
                        None => "null".to_string(),
                    };
                    format!("{}:{}", json_dumps_str(k), val)
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn fingerprint(field: Option<&JsonValue>) -> String {
    let canonical = match field {
        None => canonicalize(&JsonValue::str("<absent>")),
        Some(v) => canonicalize(v),
    };
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::new();
    for b in digest.iter() {
        hex.push_str(&format!("{:02x}", b));
    }
    hex[..12].to_string()
}

struct Desc {
    declared: bool,
    fingerprint: String,
    has_require_branch: bool,
    exposes_package_json: bool,
    parse_state: String,
    index: ExportsIndex,
}

/// describe_exports: one-stop description of a package's exports structure.
fn describe_exports(pkg_json: &JsonValue) -> Desc {
    let field: Option<&JsonValue> = match pkg_json.get("exports") {
        Some(v) if !v.is_null() => Some(v),
        _ => None,
    };
    if field.is_none() {
        return Desc {
            declared: false,
            fingerprint: fingerprint(None),
            has_require_branch: false,
            exposes_package_json: false,
            parse_state: "NOT_DECLARED".to_string(),
            index: ExportsIndex::empty(),
        };
    }
    let index = build_exports_index(field.unwrap());
    let sub = match_subpath(&index, "./package.json");
    let exposes = sub.kind != "none" && sub.value.as_ref().map(|v| !v.is_null()).unwrap_or(false);
    Desc {
        declared: true,
        fingerprint: fingerprint(field),
        has_require_branch: has_require_branch(&index),
        exposes_package_json: exposes,
        parse_state: if index.unparseable {
            UNPARSEABLE.to_string()
        } else {
            "OK".to_string()
        },
        index,
    }
}

// ------------------------------------------------------------------ posix path helpers
fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let mut initial_slashes: usize = if path.starts_with('/') { 1 } else { 0 };
    if path.starts_with("//") && !path.starts_with("///") {
        initial_slashes = 2;
    }
    let mut new_comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        let last_is_dotdot = new_comps.last().map(|c| *c == "..").unwrap_or(false);
        if comp != ".." || (initial_slashes == 0 && new_comps.is_empty()) || last_is_dotdot {
            new_comps.push(comp);
        } else if !new_comps.is_empty() {
            new_comps.pop();
        }
    }
    let joined = new_comps.join("/");
    let mut out = String::new();
    if initial_slashes > 0 {
        for _ in 0..initial_slashes {
            out.push('/');
        }
    }
    out.push_str(&joined);
    if out.is_empty() {
        ".".to_string()
    } else {
        out
    }
}

fn posix_dirname(p: &str) -> String {
    match p.rfind('/') {
        Some(i) => p[..i].to_string(),
        None => String::new(),
    }
}

fn posix_join(a: &str, b: &str) -> String {
    if b.starts_with('/') {
        return b.to_string();
    }
    if a.is_empty() {
        return b.to_string();
    }
    if a.ends_with('/') {
        return format!("{}{}", a, b);
    }
    format!("{}/{}", a, b)
}

fn re_escape(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('\\');
            out.push(ch);
        }
    }
    out
}

// ------------------------------------------------------------------ check.py regexes
macro_rules! lazy_re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static CELL: OnceLock<Regex> = OnceLock::new();
            re_of(&CELL, $pat, false)
        }
    };
}

lazy_re!(re_exports_dot, r"\bexports\s*\.\s*([A-Za-z0-9_$]+)\s*=");
lazy_re!(
    re_exports_bracket,
    r#"\bexports\s*\[\s*["']([A-Za-z0-9_$]+)["']\s*\]\s*="#
);
lazy_re!(
    re_define_prop_exports,
    r#"\bObject\.defineProperty\s*\(\s*exports\s*,\s*["']([A-Za-z0-9_$]+)["']"#
);
lazy_re!(
    re_define_prop_module,
    r#"\bObject\.defineProperty\s*\(\s*module\.exports\s*,\s*["']([A-Za-z0-9_$]+)["']"#
);
lazy_re!(
    re_export_star_require,
    r#"__exportStar\s*\(\s*require\s*\(\s*["']([^"']+)["']\s*\)"#
);
lazy_re!(
    re_var_require,
    r#"(?:const|let|var)\s+([A-Za-z0-9_$]+)\s*=\s*require\s*\(\s*["']([^"']+)["']\s*\)"#
);
lazy_re!(re_has_module_exports, r"\bmodule\.exports\s*=");
lazy_re!(
    re_direct_name,
    r"(?:^|,)\s*(?:(?:async|const|let|var|function)\s+)?([A-Za-z0-9_$]+)\s*(?:[:(,]|\Z)"
);
lazy_re!(
    re_export_decl,
    r"\bexport\s+(?:async\s+)?(?:function|class|const|let|var)\s+([A-Za-z0-9_$]+)"
);
lazy_re!(re_export_braces, r"\bexport\s*\{([^}]*)\}");
lazy_re!(re_has_export_default, r"\bexport\s+default\b");
lazy_re!(
    re_export_from,
    r#"\bexport\s+(?:\*|\{[^}]*\})\s+from\s+["']([^"']+)["']"#
);
lazy_re!(
    re_export_star_as,
    r#"\bexport\s+\*\s+as\s+[A-Za-z0-9_$]+\s+from\s+["']([^"']+)["']"#
);

fn re_module_exports_assign() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re_of(
        &CELL,
        r"module\.exports\s*=\s*\{([\s\S]*?)\}\s*;?\s*$",
        true,
    )
}

fn re_split_as() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re_of(&CELL, r"\s+as\s+", false)
}

fn is_esm_file(rel: &str, file_type: Option<&JsonValue>) -> bool {
    if rel.ends_with(".mjs") {
        return true;
    }
    if rel.ends_with(".cjs") {
        return false;
    }
    matches!(file_type, Some(JsonValue::Str(s)) if s == "module")
}

#[derive(Clone)]
struct FileEntry {
    text: String,
    type_: Option<JsonValue>,
}

#[derive(Clone)]
struct DepRecord {
    #[allow(dead_code)]
    name: JsonValue,
    installed_version: Option<JsonValue>,
    declared_range: Option<JsonValue>,
    type_: Option<JsonValue>,
    files: Vec<(String, FileEntry)>,
    #[allow(dead_code)]
    declared: bool,
    #[allow(dead_code)]
    fingerprint: String,
    has_require_branch: bool,
    #[allow(dead_code)]
    exposes_package_json: bool,
    parse_state: String,
    index: ExportsIndex,
}

fn build_dep_index(record: &JsonValue) -> DepRecord {
    let mut files: Vec<(String, FileEntry)> = Vec::new();
    if let Some(JsonValue::Object(pairs)) = record.get("files") {
        for (rel, entry) in pairs.iter() {
            let text = match entry.get("text") {
                Some(v) => py_str(v),
                None => String::new(),
            };
            let type_ = entry.get("type").cloned();
            files.push((rel.clone(), FileEntry { text, type_ }));
        }
    }
    let desc = describe_exports(record);
    DepRecord {
        name: record.get("name").cloned().unwrap_or(JsonValue::Null),
        installed_version: record.get("installed_version").cloned(),
        declared_range: record.get("declared_range").cloned(),
        type_: record.get("type").cloned(),
        files,
        declared: desc.declared,
        fingerprint: desc.fingerprint,
        has_require_branch: desc.has_require_branch,
        exposes_package_json: desc.exposes_package_json,
        parse_state: desc.parse_state,
        index: desc.index,
    }
}

struct SurfaceRead {
    ok: bool,
    reason: Option<String>,
    names: Vec<String>,
    relative_from: Vec<String>,
}

fn add_name(names: &mut Vec<String>, s: Option<String>) {
    if let Some(x) = s {
        if !names.contains(&x) {
            names.push(x);
        }
    }
}

fn read_cjs_surface(text: &str) -> SurfaceRead {
    let c = chars_of(text);
    let mut names: Vec<String> = Vec::new();
    let mut relative_from: Vec<String> = Vec::new();
    for m in re_exports_dot().finditer_chars(&c) {
        add_name(&mut names, gstr(&c, &m, 1));
    }
    for m in re_exports_bracket().finditer_chars(&c) {
        add_name(&mut names, gstr(&c, &m, 1));
    }
    for m in re_define_prop_exports().finditer_chars(&c) {
        add_name(&mut names, gstr(&c, &m, 1));
    }
    for m in re_define_prop_module().finditer_chars(&c) {
        add_name(&mut names, gstr(&c, &m, 1));
    }
    for m in re_export_star_require().finditer_chars(&c) {
        if let Some(g) = gstr(&c, &m, 1) {
            relative_from.push(g);
        }
    }
    let mut bound: Vec<(String, String)> = Vec::new();
    for m in re_var_require().finditer_chars(&c) {
        let g1 = gstr(&c, &m, 1);
        let g2 = gstr(&c, &m, 2);
        if let (Some(ident), Some(target)) = (g1, g2) {
            if target.starts_with('.') {
                if let Some(e) = bound.iter_mut().find(|(k, _)| *k == ident) {
                    e.1 = target;
                } else {
                    bound.push((ident, target));
                }
            }
        }
    }
    for (ident, target) in bound.iter() {
        let pat = format!(r"\bObject\.keys\s*\(\s*{}\s*\)", re_escape(ident));
        let rx = Regex::new(&pat, false);
        if rx.find_from(&c, 0).is_some() {
            relative_from.push(target.clone());
        }
    }
    let direct = re_module_exports_assign().find_from(&c, 0);
    if let Some(m) = direct {
        if let Some((a, b)) = m.group_span(1) {
            let inner = substr(&c, a, b);
            let ic = chars_of(&inner);
            for m2 in re_direct_name().finditer_chars(&ic) {
                add_name(&mut names, gstr(&ic, &m2, 1));
            }
        }
    }
    if re_has_module_exports().find_from(&c, 0).is_some()
        && names.is_empty()
        && relative_from.is_empty()
    {
        return SurfaceRead {
            ok: false,
            reason: Some("module.exports 为表达式/标识符，具名导出集不可静态确定".to_string()),
            names: Vec::new(),
            relative_from: Vec::new(),
        };
    }
    SurfaceRead {
        ok: true,
        reason: None,
        names,
        relative_from,
    }
}

fn read_esm_surface(text: &str) -> SurfaceRead {
    let c = chars_of(text);
    let mut names: Vec<String> = Vec::new();
    let mut relative_from: Vec<String> = Vec::new();
    for m in re_export_decl().finditer_chars(&c) {
        add_name(&mut names, gstr(&c, &m, 1));
    }
    for m in re_export_braces().finditer_chars(&c) {
        if let Some(g) = gstr(&c, &m, 1) {
            for item in g.split(',') {
                let parts = re_split_as().split(item);
                let raw = parts.last().cloned().unwrap_or_default();
                let name = py_strip(&raw).to_string();
                if !name.is_empty() && !name.starts_with("type ") && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    if re_has_export_default().find_from(&c, 0).is_some() {
        add_name(&mut names, Some("default".to_string()));
    }
    for m in re_export_from().finditer_chars(&c) {
        if let Some(g) = gstr(&c, &m, 1) {
            relative_from.push(g);
        }
    }
    for m in re_export_star_as().finditer_chars(&c) {
        if let Some(g) = gstr(&c, &m, 1) {
            relative_from.push(g);
        }
    }
    let saw_reexport_external = relative_from.iter().any(|f| !f.starts_with('.'));
    if saw_reexport_external
        && names.is_empty()
        && relative_from.iter().all(|f| !f.starts_with('.'))
    {
        return SurfaceRead {
            ok: false,
            reason: Some("仅外部 re-export，具名导出集需递归解析（首期不复刻）".to_string()),
            names: Vec::new(),
            relative_from: Vec::new(),
        };
    }
    SurfaceRead {
        ok: true,
        reason: None,
        names,
        relative_from,
    }
}

fn read_export_surface(dep: &DepRecord, target_rel: &str) -> SurfaceRead {
    let mut seen: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut pending: Vec<String> = vec![target_rel.to_string()];
    let mut saw_reexport_external = false;
    let mut external_from: Option<String> = None;
    while let Some(next) = pending.pop() {
        let rel = posix_normpath(&next);
        if seen.contains(&rel) {
            continue;
        }
        seen.push(rel.clone());
        let entry = dep.files.iter().find(|(k, _)| *k == rel).map(|(_, v)| v);
        let entry = match entry {
            Some(e) => e,
            None => {
                let reason = format!("目标文件不可读: {}（missing）", rel);
                if seen.len() == 1 {
                    return SurfaceRead {
                        ok: false,
                        reason: Some(reason),
                        names: Vec::new(),
                        relative_from: Vec::new(),
                    };
                }
                saw_reexport_external = true;
                if external_from.is_none() {
                    external_from = Some(reason);
                }
                continue;
            }
        };
        let text = entry.text.clone();
        let is_esm = is_esm_file(&rel, entry.type_.as_ref());
        let r = if is_esm {
            read_esm_surface(&text)
        } else {
            read_cjs_surface(&text)
        };
        if !r.ok {
            if seen.len() == 1 {
                return r;
            }
            saw_reexport_external = true;
            if external_from.is_none() {
                external_from = r.reason.clone();
            }
            continue;
        }
        for n in r.names.iter() {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
        for nxt in r.relative_from.iter() {
            if !nxt.starts_with("./") && !nxt.starts_with("../") {
                saw_reexport_external = true;
                if external_from.is_none() {
                    external_from = Some(format!("外部 re-export: {}", nxt));
                }
                continue;
            }
            let dir = posix_dirname(&rel);
            pending.push(posix_normpath(&posix_join(&dir, nxt)));
        }
    }
    if names.is_empty() && saw_reexport_external {
        return SurfaceRead {
            ok: false,
            reason: Some(external_from.unwrap_or_default()),
            names: Vec::new(),
            relative_from: Vec::new(),
        };
    }
    SurfaceRead {
        ok: true,
        reason: None,
        names,
        relative_from: Vec::new(),
    }
}

// ------------------------------------------------------------------ specifier split
#[derive(Clone)]
struct Split {
    name: String,
    subpath: String,
}

fn split_specifier(specifier: Option<&str>) -> Option<Split> {
    let s = specifier?;
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split('/').collect();
    if s.starts_with('@') {
        if parts.len() < 2 {
            return None;
        }
        let name = format!("{}/{}", parts[0], parts[1]);
        let has_rest = parts.len() > 2;
        let rest = parts[2..].join("/");
        return Some(Split {
            name,
            subpath: if has_rest {
                format!("./{}", rest)
            } else {
                ".".to_string()
            },
        });
    }
    let name = parts[0].to_string();
    let has_rest = parts.len() > 1;
    let rest = parts[1..].join("/");
    Some(Split {
        name,
        subpath: if has_rest {
            format!("./{}", rest)
        } else {
            ".".to_string()
        },
    })
}

// ------------------------------------------------------------------ check.py judge
#[derive(Clone, Debug)]
struct Point {
    file: String,
    line: i64,
    kind: String,
    specifier: Option<String>,
    imported: Vec<String>,
    note: Option<String>,
}

fn evp(pairs: Vec<(&str, JsonValue)>) -> Vec<(String, JsonValue)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn exports_keys_json(dep: &DepRecord) -> JsonValue {
    JsonValue::arr(
        dep.index
            .entries
            .iter()
            .map(|(k, _)| JsonValue::str(k.clone()))
            .collect(),
    )
}

fn resolve_target(dep: &DepRecord, sub: &SubMatch, subpath: &str, conditions: &[&str]) -> Resolved {
    let _ = dep;
    let value = if sub.kind == "pattern" {
        substitute_wildcard(
            sub.key.as_deref().unwrap_or(""),
            subpath,
            sub.value.as_ref().unwrap_or(&JsonValue::Null),
        )
    } else {
        sub.value.clone().unwrap_or(JsonValue::Null)
    };
    resolve_conditional(&value, conditions)
}

struct Judged {
    status: Option<&'static str>,
    gap: Option<Vec<(String, JsonValue)>>,
    out_of_scope: bool,
    evidence: Vec<(String, JsonValue)>,
}

fn judge_point(point: &Point, deps: &[(String, DepRecord)]) -> Judged {
    let file_v = || JsonValue::str(point.file.clone());
    let line_v = || JsonValue::Int(point.line);
    if point.kind == "ambiguous" || point.specifier.is_none() {
        let note = match &point.note {
            Some(n) if !n.is_empty() => n.clone(),
            _ => "动态 specifier".to_string(),
        };
        return Judged {
            status: Some(ST_AMBIGUOUS),
            gap: None,
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("note", JsonValue::str(note)),
            ]),
        };
    }
    let spec = match &point.specifier {
        Some(s) => s.clone(),
        None => String::new(),
    };
    let split = match split_specifier(Some(&spec)) {
        Some(s) => s,
        None => {
            return Judged {
                status: Some(ST_AMBIGUOUS),
                gap: None,
                out_of_scope: false,
                evidence: evp(vec![
                    ("file", file_v()),
                    ("line", line_v()),
                    ("note", JsonValue::str("specifier 无法切分")),
                ]),
            }
        }
    };
    let dep = match deps.iter().find(|(k, _)| *k == split.name) {
        Some((_, d)) => d,
        None => {
            return Judged {
                status: None,
                gap: None,
                out_of_scope: true,
                evidence: evp(vec![
                    ("file", file_v()),
                    ("line", line_v()),
                    (
                        "note",
                        JsonValue::str(format!("非已装依赖: {}", split.name)),
                    ),
                ]),
            }
        }
    };
    if dep.parse_state == "NO_PACKAGE_JSON" {
        return Judged {
            status: None,
            gap: Some(evp(vec![
                ("kind", JsonValue::str("NO_PACKAGE_JSON")),
                ("pkg", JsonValue::str(split.name.clone())),
                (
                    "detail",
                    JsonValue::str("依赖未安装或 package.json 不可解析"),
                ),
            ])),
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
            ]),
        };
    }
    if dep.parse_state == UNPARSEABLE {
        return Judged {
            status: None,
            gap: Some(evp(vec![
                ("kind", JsonValue::str(UNPARSEABLE)),
                ("pkg", JsonValue::str(split.name.clone())),
                (
                    "detail",
                    JsonValue::str("exports 形态无法解析，该引用点不可静态判定"),
                ),
            ])),
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
            ]),
        };
    }
    if dep.parse_state == "NOT_DECLARED" {
        return Judged {
            status: None,
            gap: Some(evp(vec![
                ("kind", JsonValue::str("EXPORTS_NOT_DECLARED")),
                ("pkg", JsonValue::str(split.name.clone())),
                (
                    "detail",
                    JsonValue::str("该包未声明 exports，首期不复刻 main 兜底解析"),
                ),
            ])),
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
            ]),
        };
    }
    let sub = match_subpath(&dep.index, &split.subpath);
    if sub.kind == "none" {
        return Judged {
            status: Some(ST_NOT_EXPORTED_SUBPATH),
            gap: None,
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
                ("rule", JsonValue::str("exports 未列该子路径")),
                ("exportsKeys", exports_keys_json(dep)),
            ]),
        };
    }
    let is_require_point = point.kind == "require";
    let esm_resolved = resolve_target(dep, &sub, &split.subpath, &COND_IMPORT);
    let own_resolved = if is_require_point {
        resolve_target(dep, &sub, &split.subpath, &COND_REQUIRE)
    } else {
        esm_resolved.clone()
    };
    if own_resolved.state == "blocked" || esm_resolved.state == "blocked" {
        return Judged {
            status: Some(ST_NOT_EXPORTED_SUBPATH),
            gap: None,
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
                ("rule", JsonValue::str("exports 显式 null 屏蔽")),
                ("exportsKeys", exports_keys_json(dep)),
            ]),
        };
    }
    let requested: Vec<String> = point
        .imported
        .iter()
        .filter(|s| s.as_str() != "*" && !s.is_empty())
        .cloned()
        .collect();
    if is_require_point {
        let type_is_module = matches!(&dep.type_, Some(JsonValue::Str(s)) if s == "module");
        let no_require_branch = !dep.has_require_branch;
        let looks_esm_only = type_is_module
            || esm_resolved
                .target
                .as_ref()
                .map(|t| t.ends_with(".mjs"))
                .unwrap_or(false);
        if looks_esm_only && no_require_branch && esm_resolved.state == "ok" {
            let esm_target = esm_resolved.target.clone().unwrap_or_default();
            let esm_surface = read_export_surface(dep, &esm_target);
            let reachable = esm_surface.ok
                && !requested.is_empty()
                && requested
                    .iter()
                    .all(|sym| sym != "default" && esm_surface.names.contains(sym));
            if !reachable {
                return Judged {
                    status: Some(ST_ESM_CJS_MISMATCH),
                    gap: None,
                    out_of_scope: false,
                    evidence: evp(vec![
                        ("file", file_v()),
                        ("line", line_v()),
                        ("pkg", JsonValue::str(split.name.clone())),
                        ("type", dep.type_.clone().unwrap_or(JsonValue::Null)),
                        ("hasRequireBranch", JsonValue::Bool(dep.has_require_branch)),
                        (
                            "requested",
                            JsonValue::arr(requested.iter().map(|s| JsonValue::str(s.clone())).collect()),
                        ),
                        (
                            "rule",
                            JsonValue::str("exports 无 require 分支，require() 得到命名空间对象，API 在 .default 下"),
                        ),
                        ("exportsKeys", exports_keys_json(dep)),
                    ]),
                };
            }
        }
    }
    let target = own_resolved;
    if target.state != "ok" {
        let view = if is_require_point {
            "require"
        } else {
            "import"
        };
        return Judged {
            status: None,
            gap: Some(evp(vec![
                ("kind", JsonValue::str("UNRESOLVABLE_TARGET")),
                ("pkg", JsonValue::str(split.name.clone())),
                (
                    "detail",
                    JsonValue::str(format!(
                        "条件集不匹配或目标非法（视角={}；state={}）",
                        view, target.state
                    )),
                ),
            ])),
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
            ]),
        };
    }
    let target_str = target.target.clone().unwrap_or_default();
    let surface = read_export_surface(dep, &target_str);
    if !surface.ok {
        return Judged {
            status: None,
            gap: Some(evp(vec![
                ("kind", JsonValue::str("EXPORT_SURFACE_UNPARSEABLE")),
                ("pkg", JsonValue::str(split.name.clone())),
                (
                    "detail",
                    JsonValue::str(surface.reason.clone().unwrap_or_default()),
                ),
                ("target", JsonValue::str(target_str.clone())),
            ])),
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
            ]),
        };
    }
    let wanted: Vec<String> = point
        .imported
        .iter()
        .filter(|s| s.as_str() != "*" && !s.is_empty())
        .cloned()
        .collect();
    if wanted.is_empty() {
        return Judged {
            status: Some(ST_RESOLVED),
            gap: None,
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
                ("target", JsonValue::str(target_str.clone())),
            ]),
        };
    }
    let missing: Vec<String> = wanted
        .iter()
        .filter(|sym| sym.as_str() != "default" && !surface.names.contains(sym))
        .cloned()
        .collect();
    if !missing.is_empty() {
        let mut sorted = surface.names.clone();
        sorted.sort();
        let avail: Vec<JsonValue> = sorted
            .iter()
            .take(20)
            .map(|s| JsonValue::str(s.clone()))
            .collect();
        return Judged {
            status: Some(ST_MISSING_EXPORT),
            gap: None,
            out_of_scope: false,
            evidence: evp(vec![
                ("file", file_v()),
                ("line", line_v()),
                ("pkg", JsonValue::str(split.name.clone())),
                ("subpath", JsonValue::str(split.subpath.clone())),
                ("target", JsonValue::str(target_str.clone())),
                (
                    "missing",
                    JsonValue::arr(missing.iter().map(|s| JsonValue::str(s.clone())).collect()),
                ),
                ("available", JsonValue::arr(avail)),
            ]),
        };
    }
    Judged {
        status: Some(ST_RESOLVED),
        gap: None,
        out_of_scope: false,
        evidence: evp(vec![
            ("file", file_v()),
            ("line", line_v()),
            ("pkg", JsonValue::str(split.name.clone())),
            ("subpath", JsonValue::str(split.subpath.clone())),
            ("target", JsonValue::str(target_str.clone())),
        ]),
    }
}

// ------------------------------------------------------------------ scan.py regexes
lazy_re!(
    re_static_import,
    r#"(?:^|[\s;{(])import\s+(?:([A-Za-z0-9_$*{}\s,]+?)\s+from\s+)?([\"'])([^\"'\n]+)\2"#
);
lazy_re!(
    re_export_from_scan,
    r#"(?:^|[\s;}])export\s+(?:\*|\{[^}]*\})\s+from\s+([\"'])([^\"'\n]+)\1"#
);
lazy_re!(
    re_require_destructured,
    r#"(?:const|let|var)\s*\{([^}]*)\}\s*=\s*require\s*\(\s*([\"'])([^\"'\n]+)\2\s*\)"#
);
lazy_re!(
    re_jest_mock,
    r#"\b(?:jest|vi)\s*\.\s*(?:mock|requireActual|importActual|doMock)\s*\(\s*([\"'])([^\"'\n]+)\1"#
);
lazy_re!(re_call_site, r"\b(require|import)\s*\(");
lazy_re!(
    re_static_arg,
    r#"^(?:\"([^\"\n]+)\"|'([^'\n]+)'|`([^`$\n]+)`)$"#
);
lazy_re!(
    re_bare_package_name,
    r#"^(@[a-z0-9-~][a-z0-9-._~]*/)?[a-z0-9-~][a-z0-9-._~]*(/[^\s\"'`]*)?$"#
);
lazy_re!(re_any_string_literal, r#"([\"'`])([^\"'`\n$\\]{2,120})\1"#);
lazy_re!(re_ident, r"[A-Za-z_$][A-Za-z0-9_$]*");
lazy_re!(
    re_decl_rhs,
    r"^\s*(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*="
);
lazy_re!(re_import_named, r"\{([^}]*)\}");
lazy_re!(re_star_as, r"\*\s*as\s+[A-Za-z0-9_$]+");
lazy_re!(re_type_prefix, r"^type\s+");
lazy_re!(re_trailing_comma, r",$");
lazy_re!(re_leading_dots, r"^\.\.\.");
lazy_re!(re_destructured_name, r"^[A-Za-z0-9_$]+$");

// ------------------------------------------------------------------ scan.py
fn scan_text(text: &str, file: &str) -> Vec<Point> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut found: Vec<Point> = Vec::new();
    for (i, line) in normalized.split('\n').enumerate() {
        for p in scan_line(line, file, (i + 1) as i64) {
            found.push(p);
        }
    }
    found
}

fn truncate_str(s: &str, n: usize) -> String {
    let t = py_strip(s);
    let count = t.chars().count();
    if count > n {
        let head: String = t.chars().take(n).collect();
        format!("{}…", head)
    } else {
        t.to_string()
    }
}

fn read_call_argument(c: &[char], open_index: usize) -> Option<String> {
    let mut depth: i64 = 0;
    let mut quote: Option<char> = None;
    let mut i = open_index;
    while i < c.len() {
        let ch = c[i];
        if let Some(q) = quote {
            if ch == '\\' {
                i += 1;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(substr(c, open_index + 1, i));
            }
        }
        i += 1;
    }
    None
}

fn parse_destructured_names(clause: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for item in clause.split(',') {
        let raw = py_strip(item);
        if raw.is_empty() {
            continue;
        }
        let cleaned = re_leading_dots().sub_first(raw, "");
        let cleaned = cleaned.split('=').next().unwrap_or("");
        let cleaned = py_strip(cleaned);
        let original = cleaned.split(':').next().unwrap_or("");
        let original = py_strip(original);
        if !original.is_empty() && re_destructured_name().match_start(original).is_some() {
            names.push(original.to_string());
        }
    }
    names
}

fn parse_import_clause(clause: Option<&str>) -> Vec<String> {
    let clause = match clause {
        Some(s) if !s.is_empty() => s,
        _ => return Vec::new(),
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(m) = re_import_named().search(clause) {
        let cc = chars_of(clause);
        if let Some(g) = gstr(&cc, &m, 1) {
            for item in g.split(',') {
                let pieces = re_split_as().split(item);
                let first = pieces.first().cloned().unwrap_or_default();
                let name = py_strip(&first);
                let name = re_type_prefix().sub_first(name, "");
                if !name.is_empty() {
                    parts.push(name);
                }
            }
        }
    }
    if re_star_as().search(clause).is_some() {
        parts.push("*".to_string());
    }
    let before_brace = clause.split('{').next().unwrap_or("");
    let before_brace = py_strip(before_brace);
    if !before_brace.is_empty() && !before_brace.starts_with('*') {
        let default_part = re_trailing_comma().sub_first(before_brace, "");
        let default_part = py_strip(&default_part).to_string();
        if !default_part.is_empty() && !default_part.starts_with('*') {
            parts.push("default".to_string());
        }
    }
    parts
}

fn scan_line(line: &str, file: &str, line_no: i64) -> Vec<Point> {
    let c = chars_of(line);
    let mut found: Vec<(usize, Point)> = Vec::new();
    for m in re_static_import().finditer_chars(&c) {
        let clause = gstr(&c, &m, 1);
        found.push((
            m.start,
            Point {
                file: file.to_string(),
                line: line_no,
                kind: "import".to_string(),
                specifier: gstr(&c, &m, 3),
                imported: parse_import_clause(clause.as_deref()),
                note: None,
            },
        ));
    }
    for m in re_export_from_scan().finditer_chars(&c) {
        found.push((
            m.start,
            Point {
                file: file.to_string(),
                line: line_no,
                kind: "export-from".to_string(),
                specifier: gstr(&c, &m, 2),
                imported: vec!["*".to_string()],
                note: None,
            },
        ));
    }
    let mut destructured: Vec<(usize, Vec<String>)> = Vec::new();
    for m in re_require_destructured().finditer_chars(&c) {
        let g0 = substr(&c, m.start, m.end);
        let idx_in = match g0.find("require") {
            Some(b) => g0[..b].chars().count(),
            None => 0,
        };
        let key = m.start + idx_in;
        let names = parse_destructured_names(&gstr(&c, &m, 1).unwrap_or_default());
        if let Some(e) = destructured.iter_mut().find(|(k, _)| *k == key) {
            e.1 = names;
        } else {
            destructured.push((key, names));
        }
    }
    for m in re_call_site().finditer_chars(&c) {
        let callee = gstr(&c, &m, 1).unwrap_or_default();
        let open_index = m.end - 1;
        let arg = read_call_argument(&c, open_index);
        match arg {
            None => {
                found.push((
                    m.start,
                    Point {
                        file: file.to_string(),
                        line: line_no,
                        kind: "ambiguous".to_string(),
                        specifier: None,
                        imported: Vec::new(),
                        note: Some(format!("{}(…跨行…)", callee)),
                    },
                ));
            }
            Some(a) => {
                let trimmed = py_strip(&a).to_string();
                if let Some(sm) = re_static_arg().fullmatch(&trimmed) {
                    let tc = chars_of(&trimmed);
                    let specifier = gstr(&tc, &sm, 1)
                        .or_else(|| gstr(&tc, &sm, 2))
                        .or_else(|| gstr(&tc, &sm, 3));
                    if callee == "require" {
                        let imported = destructured
                            .iter()
                            .find(|(k, _)| *k == m.start)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default();
                        found.push((
                            m.start,
                            Point {
                                file: file.to_string(),
                                line: line_no,
                                kind: "require".to_string(),
                                specifier,
                                imported,
                                note: None,
                            },
                        ));
                    } else {
                        found.push((
                            m.start,
                            Point {
                                file: file.to_string(),
                                line: line_no,
                                kind: "dynamic-import".to_string(),
                                specifier,
                                imported: vec!["*".to_string()],
                                note: None,
                            },
                        ));
                    }
                } else {
                    found.push((
                        m.start,
                        Point {
                            file: file.to_string(),
                            line: line_no,
                            kind: "ambiguous".to_string(),
                            specifier: None,
                            imported: Vec::new(),
                            note: Some(format!("{}({})", callee, truncate_str(&trimmed, 40))),
                        },
                    ));
                }
            }
        }
    }
    for m in re_jest_mock().finditer_chars(&c) {
        found.push((
            m.start,
            Point {
                file: file.to_string(),
                line: line_no,
                kind: "jest-mock".to_string(),
                specifier: gstr(&c, &m, 2),
                imported: Vec::new(),
                note: None,
            },
        ));
    }
    found.sort_by_key(|(pos, _)| *pos);
    found.into_iter().map(|(_, p)| p).collect()
}

fn call_argument_spans(c: &[char]) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for m in re_call_site().finditer_chars(c) {
        let open_index = m.end - 1;
        let arg = read_call_argument(c, open_index);
        let end = match arg {
            Some(a) => open_index + 1 + a.chars().count() + 1,
            None => c.len(),
        };
        spans.push((open_index + 1, end));
    }
    spans
}

fn find_bare_package_literals(text: &str, dep_names: &[String]) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = Vec::new();
    if dep_names.is_empty() {
        return out;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut dynamic_idents: Vec<String> = Vec::new();
    for line in lines.iter() {
        let c = chars_of(line);
        for m in re_call_site().finditer_chars(&c) {
            let open_index = m.end - 1;
            let arg = read_call_argument(&c, open_index);
            let arg_text = match arg {
                Some(a) => py_strip(&a).to_string(),
                None => String::new(),
            };
            if arg_text.is_empty() {
                continue;
            }
            if re_static_arg().fullmatch(&arg_text).is_some() {
                continue;
            }
            let ac = chars_of(&arg_text);
            for im in re_ident().finditer_chars(&ac) {
                if let Some(id) = gstr(&ac, &im, 0) {
                    if !dynamic_idents.contains(&id) {
                        dynamic_idents.push(id);
                    }
                }
            }
        }
    }
    for (i, line) in lines.iter().enumerate() {
        let c = chars_of(line);
        let spans = call_argument_spans(&c);
        let decl = re_decl_rhs().match_start(line);
        for m in re_any_string_literal().finditer_chars(&c) {
            if spans.iter().any(|(f, t)| *f <= m.start && m.start < *t) {
                continue;
            }
            if let Some(dm) = &decl {
                let ident = gstr(&c, dm, 1).unwrap_or_default();
                if dynamic_idents.contains(&ident) {
                    let eq = match line.find('=') {
                        Some(b) => line[..b].chars().count(),
                        None => usize::MAX,
                    };
                    if m.start >= eq {
                        continue;
                    }
                }
            }
            let raw = match gstr(&c, &m, 2) {
                Some(g) => py_strip(&g).to_string(),
                None => continue,
            };
            if re_bare_package_name().match_start(&raw).is_none() {
                continue;
            }
            let name_part = if raw.starts_with('@') {
                let parts: Vec<&str> = raw.split('/').collect();
                let take = if parts.len() >= 2 { 2 } else { parts.len() };
                parts[..take].join("/")
            } else {
                raw.split('/').next().unwrap_or("").to_string()
            };
            if !dep_names.contains(&name_part) {
                continue;
            }
            out.push((raw, (i + 1) as i64));
        }
    }
    out
}

struct ScanOut {
    points: Vec<Point>,
    gaps: Vec<Vec<(String, JsonValue)>>,
}

fn scan_sources_texts(
    sources: &[JsonValue],
    dep_names: &[String],
    max_file_bytes: Option<&JsonValue>,
) -> Result<ScanOut, OrganError> {
    let limit: i64 = match max_file_bytes {
        None => SOURCE_FILE_BYTES,
        Some(v) if v.is_null() => SOURCE_FILE_BYTES,
        Some(v) => py_int(v)?,
    };
    let mut points: Vec<Point> = Vec::new();
    let mut gaps: Vec<Vec<(String, JsonValue)>> = Vec::new();
    for source in sources.iter() {
        let rel = py_str(source.get("file").unwrap_or(&JsonValue::str("")));
        let text = py_str(source.get("text").unwrap_or(&JsonValue::str("")));
        let size = text.len() as i64;
        if size > limit {
            gaps.push(evp(vec![
                ("kind", JsonValue::str(LARGE_FILE_DOWNGRADED)),
                ("file", JsonValue::str(rel.clone())),
                (
                    "detail",
                    JsonValue::str(format!(
                        "{} 字节 > 上限 {}，降级为字符串兜底扫描",
                        size, limit
                    )),
                ),
            ]));
        }
        for p in scan_text(&text, &rel) {
            points.push(p);
        }
        if !dep_names.is_empty() {
            for (spec, line) in find_bare_package_literals(&text, dep_names) {
                let already = points.iter().any(|p| {
                    p.file == rel && p.line == line && p.specifier.as_deref() == Some(spec.as_str())
                });
                if already {
                    continue;
                }
                points.push(Point {
                    file: rel.clone(),
                    line,
                    kind: "string-literal".to_string(),
                    specifier: Some(spec),
                    imported: Vec::new(),
                    note: None,
                });
            }
        }
    }
    points.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.line.cmp(&b.line)));
    Ok(ScanOut { points, gaps })
}

// ------------------------------------------------------------------ JSON pair helpers
fn jget<'a>(pairs: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn jstr_or(pairs: &[(String, JsonValue)], key: &str, default: &str) -> String {
    match jget(pairs, key) {
        Some(v) => py_str(v),
        None => default.to_string(),
    }
}

// ------------------------------------------------------------------ drift.py
fn validate_baseline(value: Option<&JsonValue>) -> Option<&JsonValue> {
    let v = value?;
    match v {
        JsonValue::Object(_) => {
            match v.get("baselineVersion") {
                Some(JsonValue::Str(_)) => {}
                _ => return None,
            }
            match v.get("surfaces") {
                Some(JsonValue::Object(_)) => {}
                _ => return None,
            }
            Some(v)
        }
        _ => None,
    }
}

fn surface_names(baseline: &JsonValue, subpath: &str, view: &str) -> Option<Vec<JsonValue>> {
    let surfaces_ok = matches!(baseline.get("surfaces"), Some(JsonValue::Object(_)));
    let views = if surfaces_ok {
        baseline
            .get("surfaces")
            .and_then(|s| s.get(subpath))
            .cloned()
    } else {
        None
    };
    let views = match views {
        Some(v) if v.truthy() => v,
        _ => return None,
    };
    let names = match &views {
        JsonValue::Object(_) => views.get(view).cloned(),
        _ => None,
    };
    match names {
        Some(JsonValue::Array(items)) => Some(items),
        _ => None,
    }
}

fn installed_surface_names(record: &DepRecord, subpath: &str, view: &str) -> Option<Vec<String>> {
    let sub = match_subpath(&record.index, subpath);
    if sub.kind == "none" {
        return None;
    }
    let value = if sub.kind == "pattern" {
        substitute_wildcard(
            sub.key.as_deref().unwrap_or(""),
            subpath,
            sub.value.as_ref().unwrap_or(&JsonValue::Null),
        )
    } else {
        sub.value.clone().unwrap_or(JsonValue::Null)
    };
    let conds: &[&str] = if view == "require" {
        &COND_REQUIRE
    } else {
        &COND_IMPORT
    };
    let target = resolve_conditional(&value, conds);
    if target.state != "ok" {
        return None;
    }
    let surface = read_export_surface(record, &target.target.unwrap_or_default());
    if surface.ok {
        Some(surface.names)
    } else {
        None
    }
}

fn drift_all(
    deps: &[(String, DepRecord)],
    points: &[Point],
    baselines: &JsonValue,
) -> Vec<Vec<(String, JsonValue)>> {
    let mut out: Vec<Vec<(String, JsonValue)>> = Vec::new();
    for point in points.iter() {
        if let Some(d) = judge_drift_point(point, deps, baselines) {
            out.push(d);
        }
    }
    out
}

fn judge_drift_point(
    point: &Point,
    deps: &[(String, DepRecord)],
    baselines: &JsonValue,
) -> Option<Vec<(String, JsonValue)>> {
    if point.kind == "ambiguous" || point.specifier.is_none() {
        return None;
    }
    let spec = point.specifier.clone().unwrap_or_default();
    let split = split_specifier(Some(&spec))?;
    let record = match deps.iter().find(|(k, _)| *k == split.name) {
        Some((_, d)) => d,
        None => return None,
    };
    let wanted: Vec<String> = point
        .imported
        .iter()
        .filter(|s| s.as_str() != "*" && !s.is_empty())
        .cloned()
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let base: Vec<(String, JsonValue)> = vec![
        ("pkg".to_string(), JsonValue::str(split.name.clone())),
        ("file".to_string(), JsonValue::str(point.file.clone())),
        ("line".to_string(), JsonValue::Int(point.line)),
        ("specifier".to_string(), JsonValue::str(spec.clone())),
    ];
    let baseline = validate_baseline(baselines.get(&split.name));
    let installed = record.installed_version.clone();
    let baseline = match baseline {
        Some(b) => b,
        None => {
            let mut fields = base.clone();
            fields.push(("status".to_string(), JsonValue::str(NO_BASELINE)));
            fields.push((
                "installedVersion".to_string(),
                installed.clone().unwrap_or(JsonValue::Null),
            ));
            fields.push((
                "declaredRange".to_string(),
                record.declared_range.clone().unwrap_or(JsonValue::Null),
            ));
            let installed_text = match &installed {
                Some(v) if v.truthy() => py_str(v),
                _ => "<未安装>".to_string(),
            };
            fields.push((
                "detail".to_string(),
                JsonValue::str(format!(
                    "无离线基线（{}@{}），不猜",
                    split.name, installed_text
                )),
            ));
            fields.push((
                "why".to_string(),
                JsonValue::str("基线映射里没有该包的历史版本导出面（或文件读不出/形状不对）"),
            ));
            return Some(fields);
        }
    };
    let bv = baseline
        .get("baselineVersion")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let installed_truthy = installed.as_ref().map(|v| v.truthy()).unwrap_or(false);
    if installed_truthy {
        let inst = installed.clone().unwrap_or(JsonValue::Null);
        if inst == bv {
            let mut fields = base.clone();
            fields.push(("status".to_string(), JsonValue::Null));
            fields.push(("installedVersion".to_string(), inst));
            fields.push(("baselineVersion".to_string(), bv.clone()));
            fields.push((
                "detail".to_string(),
                JsonValue::str(format!("已装版本即基线版本 {}，无漂移可比", py_str(&bv))),
            ));
            return Some(fields);
        }
    }
    let view = if point.kind == "require" {
        "require"
    } else {
        "import"
    };
    let baseline_names = match surface_names(baseline, &split.subpath, view) {
        Some(n) => n,
        None => {
            let mut fields = base.clone();
            fields.push(("status".to_string(), JsonValue::str(NO_BASELINE)));
            fields.push((
                "installedVersion".to_string(),
                installed.clone().unwrap_or(JsonValue::Null),
            ));
            fields.push(("baselineVersion".to_string(), bv.clone()));
            fields.push((
                "detail".to_string(),
                JsonValue::str(format!(
                    "基线 {} 未收录 {} 的 {} 视角导出面，不猜",
                    py_str(&bv),
                    split.subpath,
                    view
                )),
            ));
            return Some(fields);
        }
    };
    let installed_names = match installed_surface_names(record, &split.subpath, view) {
        Some(n) => n,
        None => {
            let mut fields = base.clone();
            fields.push(("status".to_string(), JsonValue::str(NO_BASELINE)));
            fields.push((
                "installedVersion".to_string(),
                installed.clone().unwrap_or(JsonValue::Null),
            ));
            fields.push(("baselineVersion".to_string(), bv.clone()));
            let inst_text = match &installed {
                Some(v) => py_str(v),
                None => "None".to_string(),
            };
            fields.push((
                "detail".to_string(),
                JsonValue::str(format!(
                    "已装 {} 的 {}（{}）导出面读不出，不猜",
                    inst_text, split.subpath, view
                )),
            ));
            return Some(fields);
        }
    };
    let missing: Vec<String> = wanted
        .iter()
        .filter(|sym| {
            baseline_names
                .iter()
                .any(|b| b.as_str() == Some(sym.as_str()))
                && !installed_names.contains(sym)
        })
        .cloned()
        .collect();
    if !missing.is_empty() {
        let mut sorted = missing.clone();
        sorted.sort();
        let mut fields = base.clone();
        fields.push(("status".to_string(), JsonValue::str(DRIFT)));
        fields.push((
            "installedVersion".to_string(),
            installed.clone().unwrap_or(JsonValue::Null),
        ));
        fields.push(("baselineVersion".to_string(), bv.clone()));
        fields.push((
            "declaredRange".to_string(),
            record.declared_range.clone().unwrap_or(JsonValue::Null),
        ));
        fields.push(("subpath".to_string(), JsonValue::str(split.subpath.clone())));
        fields.push((
            "missing".to_string(),
            JsonValue::arr(sorted.iter().map(|s| JsonValue::str(s.clone())).collect()),
        ));
        let declared_text = match &record.declared_range {
            Some(v) if v.truthy() => py_str(v),
            _ => "<未声明>".to_string(),
        };
        let inst_text = match &installed {
            Some(v) => py_str(v),
            None => "None".to_string(),
        };
        fields.push((
            "detail".to_string(),
            JsonValue::str(format!(
                "声明 range {}，基线 {} 有这些导出、已装 {} 没有了",
                declared_text,
                py_str(&bv),
                inst_text
            )),
        ));
        fields.push((
            "rule".to_string(),
            JsonValue::str("旧仓 plan/03 §5：判据是符号行为，不是 semver 字符串"),
        ));
        return Some(fields);
    }
    let mut fields = base.clone();
    fields.push(("status".to_string(), JsonValue::Null));
    fields.push((
        "installedVersion".to_string(),
        installed.clone().unwrap_or(JsonValue::Null),
    ));
    fields.push(("baselineVersion".to_string(), bv.clone()));
    fields.push(("subpath".to_string(), JsonValue::str(split.subpath.clone())));
    let inst_text = match &installed {
        Some(v) => py_str(v),
        None => "None".to_string(),
    };
    fields.push((
        "detail".to_string(),
        JsonValue::str(format!(
            "基线 {} 与已装 {} 都有本点引用的符号",
            py_str(&bv),
            inst_text
        )),
    ));
    Some(fields)
}

// ------------------------------------------------------------------ api
const RULE_IDS_GAP: [&str; 9] = [
    "dp-no-package-json",
    "dp-exports-unparseable",
    "dp-exports-not-declared",
    "dp-unresolvable-target",
    "dp-export-surface-unparseable",
    "dp-no-baseline",
    "dp-large-file-downgraded",
    "dp-unreadable-file",
    "dp-input-gap",
];

fn gap_rule_id(kind: &str) -> &'static str {
    match kind {
        "NO_PACKAGE_JSON" => "dp-no-package-json",
        "UNPARSEABLE" => "dp-exports-unparseable",
        "EXPORTS_NOT_DECLARED" => "dp-exports-not-declared",
        "UNRESOLVABLE_TARGET" => "dp-unresolvable-target",
        "EXPORT_SURFACE_UNPARSEABLE" => "dp-export-surface-unparseable",
        "NO-BASELINE" => "dp-no-baseline",
        "LARGE_FILE_DOWNGRADED" => "dp-large-file-downgraded",
        "UNREADABLE_FILE" => "dp-unreadable-file",
        _ => "dp-input-gap",
    }
}

fn status_rule(status: &str) -> Option<&'static str> {
    match status {
        ST_RESOLVED => Some("dp-resolved"),
        ST_MISSING_EXPORT => Some("dp-missing-export"),
        ST_ESM_CJS_MISMATCH => Some("dp-esm-cjs-mismatch"),
        ST_NOT_EXPORTED_SUBPATH => Some("dp-not-exported-subpath"),
        ST_AMBIGUOUS => Some("dp-ambiguous"),
        _ => None,
    }
}

type Seen = Vec<((String, String), i64)>;

fn dedupe_path(rule_id: &str, path: &str, seen: &mut Seen) -> String {
    let key = (rule_id.to_string(), path.to_string());
    if let Some((_, c)) = seen.iter_mut().find(|(k, _)| *k == key) {
        *c += 1;
        format!("{}#{}", path, *c)
    } else {
        seen.push((key, 1));
        path.to_string()
    }
}

fn finding_message(finding: &[(String, JsonValue)]) -> String {
    let status = jget(finding, "status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match status {
        ST_MISSING_EXPORT => {
            let missing = join_str_list(jget(finding, "missing"));
            let available = join_str_list(jget(finding, "available"));
            let avail = if available.is_empty() {
                "（无）".to_string()
            } else {
                available
            };
            format!("缺少导出符号 {}（可用前 20：{}）", missing, avail)
        }
        ST_ESM_CJS_MISMATCH => {
            "require() 拿到命名空间对象，API 在 .default 下（exports 无 require 分支）".to_string()
        }
        ST_NOT_EXPORTED_SUBPATH => {
            let subpath = jstr_or(finding, "subpath", ".");
            let rule = jstr_or(finding, "rule", "");
            format!("子路径 {} 未被 exports 暴露（{}）", subpath, rule)
        }
        DRIFT => {
            let bv = jstr_or(finding, "baselineVersion", "None");
            let missing = join_str_list(jget(finding, "missing"));
            let installed = jstr_or(finding, "installedVersion", "None");
            format!(
                "版本行为漂移：基线 {} 有 {}，已装 {} 没有",
                bv, missing, installed
            )
        }
        ST_AMBIGUOUS => {
            let note = match jget(finding, "note") {
                Some(v) if v.truthy() => py_str(v),
                _ => "动态 specifier".to_string(),
            };
            format!("动态形态，不可静态判定（不代表代码有错）：{}", note)
        }
        _ => "RESOLVED：该符号在声明的入口下确实导出".to_string(),
    }
}

fn join_str_list(v: Option<&JsonValue>) -> String {
    match v {
        Some(JsonValue::Array(items)) => {
            items.iter().map(py_str).collect::<Vec<String>>().join(",")
        }
        Some(JsonValue::Null) | None => String::new(),
        Some(other) => py_str(other),
    }
}

fn finding_record(
    finding: &[(String, JsonValue)],
    basis: &Basis,
    seen: Option<&mut Seen>,
) -> Result<Record, OrganError> {
    let status = jget(finding, "status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let (rule_id, verdict): (&str, &str) = if status == DRIFT {
        ("dp-version-behavior-drift", ERROR)
    } else if PROBLEM_STATUSES.contains(&status) {
        (status_rule(status).unwrap_or("dp-missing-export"), ERROR)
    } else {
        (status_rule(status).unwrap_or("dp-ambiguous"), INFO)
    };
    let file = jstr_or(finding, "file", "");
    let line = jstr_or(finding, "line", "");
    let specifier = match jget(finding, "specifier") {
        Some(v) if v.truthy() => py_str(v),
        _ => String::new(),
    };
    let mut path = format!("{}:{}:{}", file, line, specifier);
    if let Some(s) = seen {
        path = dedupe_path(rule_id, &path, s);
    }
    let message = finding_message(finding);
    rec(basis, rule_id, verdict, &message, &path, finding.to_vec())
}

fn gap_record(
    row: &[(String, JsonValue)],
    basis: &Basis,
    seen: Option<&mut Seen>,
) -> Result<Record, OrganError> {
    let kind = jstr_or(row, "kind", "");
    let rule_id = gap_rule_id(&kind);
    let file = jget(row, "file");
    let pkg = jget(row, "pkg");
    let mut path;
    if let Some(f) = file {
        if !f.is_null() {
            let line = match jget(row, "line") {
                Some(l) if !l.is_null() => py_str(l),
                _ => String::new(),
            };
            path = format!("{}:{}", py_str(f), line);
        } else if let Some(p) = pkg {
            if !p.is_null() {
                path = py_str(p);
            } else {
                path = kind.clone();
            }
        } else {
            path = kind.clone();
        }
    } else if let Some(p) = pkg {
        if !p.is_null() {
            path = py_str(p);
        } else {
            path = kind.clone();
        }
    } else {
        path = kind.clone();
    }
    if let Some(s) = seen {
        path = dedupe_path(rule_id, &path, s);
    }
    let detail = match jget(row, "detail") {
        Some(v) if v.truthy() => py_str(v),
        _ => kind.clone(),
    };
    let message = format!(
        "{}（算不了/覆盖率缺口：旧仓退出码 3 族，账本化为阻断记录）",
        detail
    );
    rec(basis, rule_id, ERROR, &message, &path, row.to_vec())
}

fn sort_key_gap(g: &[(String, JsonValue)]) -> String {
    let kind = jstr_or(g, "kind", "");
    let pkg = jstr_or(g, "pkg", "");
    let file = jstr_or(g, "file", "");
    let line = match jget(g, "line") {
        Some(v) if v.truthy() => py_str(v),
        _ => "0".to_string(),
    };
    format!("{}|{}|{}|{}", kind, pkg, file, line)
}

fn sort_gaps(rows: &[Vec<(String, JsonValue)>]) -> Vec<Vec<(String, JsonValue)>> {
    let mut out = rows.to_vec();
    out.sort_by_key(|a| sort_key_gap(a));
    out
}

fn gap_records(
    rows: &[Vec<(String, JsonValue)>],
    basis: &Basis,
) -> Result<Vec<Record>, OrganError> {
    let mut out: Vec<Record> = Vec::new();
    for row in sort_gaps(rows) {
        out.push(gap_record(&row, basis, None)?);
    }
    Ok(out)
}

fn finding_sort_key(f: &[(String, JsonValue)]) -> (String, i64, String) {
    let file = jstr_or(f, "file", "");
    let line = match jget(f, "line") {
        Some(v) if v.truthy() => py_int(v).unwrap_or(0),
        _ => 0,
    };
    let status = jstr_or(f, "status", "");
    (file, line, status)
}

fn sort_findings(findings: &[Vec<(String, JsonValue)>]) -> Vec<Vec<(String, JsonValue)>> {
    let mut out = findings.to_vec();
    out.sort_by(|a, b| {
        let ka = finding_sort_key(a);
        let kb = finding_sort_key(b);
        ka.0.cmp(&kb.0)
            .then_with(|| ka.1.cmp(&kb.1))
            .then_with(|| ka.2.cmp(&kb.2))
    });
    out
}

fn point_key(f: &[(String, JsonValue)]) -> String {
    let file = jstr_or(f, "file", "");
    let line = jstr_or(f, "line", "");
    let specifier = match jget(f, "specifier") {
        Some(v) if !v.is_null() => py_str(v),
        _ => String::new(),
    };
    format!("{}|{}|{}", file, line, specifier)
}

type DepsBuild = (Vec<(String, DepRecord)>, Vec<Record>);

fn build_deps(
    declared: &JsonValue,
    installed: &JsonValue,
    basis: &Basis,
) -> Result<DepsBuild, OrganError> {
    let mut declared_clean: Vec<(String, String)> = Vec::new();
    if let JsonValue::Object(pairs) = declared {
        for (name, rng) in pairs.iter() {
            if let JsonValue::Str(s) = rng {
                declared_clean.push((name.clone(), s.clone()));
            }
        }
    }
    declared_clean.sort_by(|a, b| a.0.cmp(&b.0));
    let mut records: Vec<Record> = Vec::new();
    let mut deps: Vec<(String, DepRecord)> = Vec::new();
    for (name, rng) in declared_clean.iter() {
        let record_src = installed.get(name).cloned();
        let is_dict = matches!(&record_src, Some(v) if is_object(v));
        if is_dict {
            let mut rec_json = record_src.unwrap();
            rec_json.set("name", JsonValue::str(name.clone()));
            rec_json.set("declared_range", JsonValue::str(rng.clone()));
            let record = build_dep_index(&rec_json);
            if record.parse_state == UNPARSEABLE {
                let row = evp(vec![
                    ("kind", JsonValue::str(UNPARSEABLE)),
                    ("pkg", JsonValue::str(name.clone())),
                    (
                        "detail",
                        JsonValue::str("exports 字段形态无法按 Node 语义解析"),
                    ),
                ]);
                records.push(gap_record(&row, basis, None)?);
            }
            deps.push((name.clone(), record));
        } else {
            deps.push((
                name.clone(),
                DepRecord {
                    name: JsonValue::str(name.clone()),
                    installed_version: None,
                    declared_range: Some(JsonValue::str(rng.clone())),
                    type_: None,
                    files: Vec::new(),
                    declared: false,
                    fingerprint: String::new(),
                    has_require_branch: false,
                    exposes_package_json: false,
                    parse_state: "NO_PACKAGE_JSON".to_string(),
                    index: ExportsIndex::empty(),
                },
            ));
            let row = evp(vec![
                ("kind", JsonValue::str("NO_PACKAGE_JSON")),
                ("pkg", JsonValue::str(name.clone())),
                (
                    "detail",
                    JsonValue::str("node_modules 下没有该包的 package.json"),
                ),
            ]);
            records.push(gap_record(&row, basis, None)?);
        }
    }
    Ok((deps, records))
}

fn check_flow(
    declared: &JsonValue,
    installed: &JsonValue,
    sources: &[JsonValue],
    baselines: &JsonValue,
    options: &JsonValue,
    basis: &Basis,
    records: &mut Vec<Record>,
) -> Result<i64, OrganError> {
    let (deps, deps_records) = build_deps(declared, installed, basis)?;
    records.extend(deps_records);
    let dep_names: Vec<String> = deps.iter().map(|(k, _)| k.clone()).collect();
    let scan = scan_sources_texts(sources, &dep_names, options.get("max_file_bytes"))?;
    records.extend(gap_records(&scan.gaps, basis)?);

    let mut findings: Vec<Vec<(String, JsonValue)>> = Vec::new();
    let mut gap_rows: Vec<Vec<(String, JsonValue)>> = Vec::new();
    for point in scan.points.iter() {
        let judged = judge_point(point, &deps);
        if let Some(gap) = &judged.gap {
            let mut row = gap.clone();
            row.push(("file".to_string(), JsonValue::str(point.file.clone())));
            row.push(("line".to_string(), JsonValue::Int(point.line)));
            gap_rows.push(row);
            continue;
        }
        if judged.out_of_scope {
            continue;
        }
        let st = match judged.status {
            Some(s) => s,
            None => continue,
        };
        let mut f: Vec<(String, JsonValue)> = vec![("status".to_string(), JsonValue::str(st))];
        f.extend(judged.evidence.iter().cloned());
        f.push(("kind".to_string(), JsonValue::str(point.kind.clone())));
        f.push((
            "specifier".to_string(),
            match &point.specifier {
                Some(s) => JsonValue::str(s.clone()),
                None => JsonValue::Null,
            },
        ));
        findings.push(f);
    }

    let with_drift = options
        .get("with_drift")
        .map(|v| v.truthy())
        .unwrap_or(false);
    if with_drift {
        for d in drift_all(&deps, &scan.points, baselines) {
            let status = jget(&d, "status")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            match status.as_deref() {
                Some(DRIFT) => {
                    let key = point_key(&d);
                    findings.retain(|f| point_key(f) != key);
                    let mut f: Vec<(String, JsonValue)> =
                        d.iter().filter(|(k, _)| k != "status").cloned().collect();
                    f.push(("status".to_string(), JsonValue::str(DRIFT)));
                    findings.push(f);
                }
                Some(NO_BASELINE) => {
                    gap_rows.push(evp(vec![
                        ("kind", JsonValue::str(NO_BASELINE)),
                        ("pkg", jget(&d, "pkg").cloned().unwrap_or(JsonValue::Null)),
                        ("file", jget(&d, "file").cloned().unwrap_or(JsonValue::Null)),
                        ("line", jget(&d, "line").cloned().unwrap_or(JsonValue::Null)),
                        (
                            "specifier",
                            jget(&d, "specifier").cloned().unwrap_or(JsonValue::Null),
                        ),
                        (
                            "detail",
                            jget(&d, "detail").cloned().unwrap_or(JsonValue::Null),
                        ),
                    ]));
                }
                _ => {}
            }
        }
    }

    let mut seen: Seen = Vec::new();
    for f in sort_findings(&findings) {
        records.push(finding_record(&f, basis, Some(&mut seen))?);
    }
    for row in sort_gaps(&gap_rows) {
        records.push(gap_record(&row, basis, Some(&mut seen))?);
    }
    Ok(scan.points.len() as i64)
}

fn drift_flow(
    declared: &JsonValue,
    installed: &JsonValue,
    sources: &[JsonValue],
    baselines: &JsonValue,
    options: &JsonValue,
    basis: &Basis,
    records: &mut Vec<Record>,
) -> Result<i64, OrganError> {
    let (deps, deps_records) = build_deps(declared, installed, basis)?;
    records.extend(deps_records);
    let dep_names: Vec<String> = deps.iter().map(|(k, _)| k.clone()).collect();
    let scan = scan_sources_texts(sources, &dep_names, options.get("max_file_bytes"))?;
    for d in drift_all(&deps, &scan.points, baselines) {
        let status = jget(&d, "status")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        match status.as_deref() {
            Some(DRIFT) => {
                let mut f: Vec<(String, JsonValue)> =
                    d.iter().filter(|(k, _)| k != "status").cloned().collect();
                f.push(("status".to_string(), JsonValue::str(DRIFT)));
                records.push(finding_record(&f, basis, None)?);
            }
            Some(NO_BASELINE) => {
                let row = evp(vec![
                    ("kind", JsonValue::str(NO_BASELINE)),
                    ("pkg", jget(&d, "pkg").cloned().unwrap_or(JsonValue::Null)),
                    ("file", jget(&d, "file").cloned().unwrap_or(JsonValue::Null)),
                    ("line", jget(&d, "line").cloned().unwrap_or(JsonValue::Null)),
                    (
                        "specifier",
                        jget(&d, "specifier").cloned().unwrap_or(JsonValue::Null),
                    ),
                    (
                        "detail",
                        jget(&d, "detail").cloned().unwrap_or(JsonValue::Null),
                    ),
                ]);
                records.push(gap_record(&row, basis, None)?);
            }
            _ => {}
        }
    }
    Ok(scan.points.len() as i64)
}

fn inc_count(counts: &mut Vec<(String, i64)>, key: &str) {
    if let Some(e) = counts.iter_mut().find(|(k, _)| k == key) {
        e.1 += 1;
    } else {
        counts.push((key.to_string(), 1));
    }
}

fn summary_record(
    mode: &str,
    records: &[Record],
    basis: &Basis,
    total_points: i64,
) -> Result<Record, OrganError> {
    let mut resolved = 0i64;
    let mut ambiguous = 0i64;
    let mut problems = 0i64;
    let mut gaps = 0i64;
    let mut by_status: Vec<(String, i64)> = Vec::new();
    for record in records.iter() {
        if record.key == "dp-summary" {
            continue;
        }
        let status_val = record
            .evidence
            .iter()
            .find(|(k, _)| k == "status")
            .map(|(_, v)| v.clone());
        let truthy = status_val.as_ref().map(|v| v.truthy()).unwrap_or(false);
        if truthy {
            let s = py_str(status_val.as_ref().unwrap());
            inc_count(&mut by_status, &s);
        }
        let st_str: Option<String> = if truthy {
            status_val
                .as_ref()
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        } else {
            None
        };
        let is_problem = st_str
            .as_deref()
            .map(|s| PROBLEM_STATUSES.contains(&s) || s == DRIFT)
            .unwrap_or(false);
        if is_problem {
            problems += 1;
        } else if RULE_IDS_GAP.contains(&record.key.as_str()) {
            gaps += 1;
        } else if st_str.as_deref() == Some(ST_RESOLVED) {
            resolved += 1;
        } else if st_str.as_deref() == Some(ST_AMBIGUOUS) {
            ambiguous += 1;
        }
    }
    by_status.sort_by(|a, b| a.0.cmp(&b.0));
    let message = format!(
        "mode={}：problems={} gaps={} resolved={} ambiguous={} totalPoints={}",
        mode, problems, gaps, resolved, ambiguous, total_points
    );
    let evidence = evp(vec![
        ("mode", JsonValue::str(mode.to_string())),
        ("totalPoints", JsonValue::Int(total_points)),
        ("resolved", JsonValue::Int(resolved)),
        ("ambiguous", JsonValue::Int(ambiguous)),
        ("problems", JsonValue::Int(problems)),
        ("gaps", JsonValue::Int(gaps)),
        (
            "byStatus",
            JsonValue::obj_owned(
                by_status
                    .iter()
                    .map(|(k, v)| (k.clone(), JsonValue::Int(*v)))
                    .collect(),
            ),
        ),
    ]);
    rec(basis, "dp-summary", INFO, &message, "summary", evidence)
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_val = subject
        .get("mode")
        .cloned()
        .unwrap_or_else(|| JsonValue::str(DEFAULT_MODE));
    let mode = mode_val.as_str().unwrap_or("").to_string();
    if !MODES.contains(&mode.as_str()) {
        return Err(OrganError::value_error(format!(
            "mode 必须是 {} 之一，实际 {}",
            MODES.join("/"),
            mode_val.py_repr()
        )));
    }
    let empty_obj = JsonValue::Object(Vec::new());
    let empty_arr = JsonValue::Array(Vec::new());

    let project = match subject.get("project") {
        Some(v) if is_object(v) => v,
        _ => {
            return Err(OrganError::value_error(
                "project 必须是 JSON 对象（依赖面事实）",
            ))
        }
    };
    let declared = match project.get("declared_deps") {
        Some(v) if is_object(v) => v,
        _ => {
            return Err(OrganError::value_error(
                "project.declared_deps 必须是对象（dependencies ∪ devDependencies）",
            ))
        }
    };
    let installed = match project.get("deps") {
        Some(v) => v,
        None => &empty_obj,
    };
    if !is_object(installed) {
        return Err(OrganError::value_error(
            "project.deps 必须是对象（node_modules 依赖事实）",
        ));
    }
    let sources = match subject.get("sources") {
        Some(v) => v,
        None => &empty_arr,
    };
    let sources_arr: &[JsonValue] = match sources {
        JsonValue::Array(items) => items,
        _ => {
            return Err(OrganError::value_error(
                "sources 必须是 [{file, text}] 数组",
            ))
        }
    };
    if sources_arr.iter().any(|s| !is_object(s)) {
        return Err(OrganError::value_error(
            "sources 必须是 [{file, text}] 数组",
        ));
    }
    let baselines = match subject.get("baselines") {
        Some(v) => v,
        None => &empty_obj,
    };
    if !is_object(baselines) {
        return Err(OrganError::value_error(
            "baselines 必须是对象（包名 → 基线值；无基线 = 键缺省或 null）",
        ));
    }
    let options = match subject.get("options") {
        Some(v) => v,
        None => &empty_obj,
    };
    if !is_object(options) {
        return Err(OrganError::value_error("options 必须是对象"));
    }
    let input_gaps = match subject.get("input_gaps") {
        Some(v) => v,
        None => &empty_arr,
    };
    let input_gaps_arr: &[JsonValue] = match input_gaps {
        JsonValue::Array(items) => items,
        _ => {
            return Err(OrganError::value_error(
                "input_gaps 必须是数组（输入层独有事实的 gap，如 UNREADABLE_FILE）",
            ))
        }
    };

    let mut input_gap_rows: Vec<Vec<(String, JsonValue)>> = Vec::new();
    for g in input_gaps_arr.iter() {
        if let JsonValue::Object(pairs) = g {
            input_gap_rows.push(pairs.clone());
        }
    }
    let mut records: Vec<Record> = gap_records(&input_gap_rows, basis)?;

    let total_points = if mode == "drift" {
        drift_flow(
            declared,
            installed,
            sources_arr,
            baselines,
            options,
            basis,
            &mut records,
        )?
    } else {
        check_flow(
            declared,
            installed,
            sources_arr,
            baselines,
            options,
            basis,
            &mut records,
        )?
    };
    records.push(summary_record(&mode, &records, basis, total_points)?);
    Ok(records)
}
