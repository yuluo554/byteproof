//! 三模块判定核（移植自 `merge_fidelity/judge.py`）：gitattributes 匹配、
//! blob 保真度、hunk 三分类、parity 三态、revert 校验与重放。

use super::canonical;
use super::diffparse::{self, Hunk};
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::num::py_round;
use std::collections::{BTreeMap, BTreeSet};

pub const BUILTIN_MERGE_DRIVERS: [&str; 4] = ["text", "binary", "union", "ours"];
pub const STATUS_PRESENT: &str = "PRESENT";
pub const STATUS_MISSING: &str = "MISSING";
pub const STATUS_MODIFIED: &str = "MODIFIED";
pub const BASIS_PATCHID: &str = "patchid";
pub const BASIS_APPLY: &str = "apply";
pub const NOTE_ALREADY_PRESENT: &str = "content_already_present";
pub const NOTE_PARTIAL: &str = "partial_or_context_conflict";
pub const NOTE_OTHER_PATH: &str = "content_equivalent_at_other_path";
pub const STATUS_NO_SUCCESSOR: &str = "REVERTED_NO_SUCCESSOR";
pub const STATUS_THEN_REDONE: &str = "REVERTED_THEN_REDONE";
pub const STATUS_UNVERIFIED: &str = "REVERT_UNVERIFIED";
pub const CAPABILITY_FIND_OBJECT: &str = "find-object";

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_py_space)
        .filter(|part| !part.is_empty())
        .collect()
}

fn splitlines(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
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
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn py_eq(a: &JsonValue, b: &JsonValue) -> bool {
    fn num_of(v: &JsonValue) -> Option<f64> {
        match v {
            JsonValue::Int(i) => Some(*i as f64),
            JsonValue::Bool(x) => Some(if *x { 1.0 } else { 0.0 }),
            JsonValue::Float(f) => Some(*f),
            JsonValue::BigInt(s) => s.parse::<f64>().ok(),
            _ => None,
        }
    }
    match (num_of(a), num_of(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

// ---------------------------------------------------------------- fidelity
/// 解析 `.gitattributes` 的 `merge=` 属性 → `[(pattern, driver)]`。
pub fn parse_gitattributes(text: Option<&str>) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for raw in splitlines(text.unwrap_or("")) {
        let line = py_strip(&raw);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = split_ws(line);
        if fields.len() < 2 {
            continue;
        }
        let pattern = fields[0];
        for attr in &fields[1..] {
            if let Some(driver) = attr.strip_prefix("merge=") {
                if !driver.is_empty() && !BUILTIN_MERGE_DRIVERS.contains(&driver) {
                    found.push((pattern.to_string(), driver.to_string()));
                }
            } else if *attr == "-merge" {
                found.push((pattern.to_string(), "-merge".to_string()));
            }
        }
    }
    found
}

#[derive(Debug, Clone)]
enum ClassItem {
    Ch(char),
    Range(char, char),
}

#[derive(Debug, Clone)]
enum PatToken {
    Star,
    Any,
    Lit(char),
    Class {
        negate: bool,
        items: Vec<ClassItem>,
        valid: bool,
    },
}

/// `fnmatch.fnmatchcase` 的模式编译（`*` `?` `[...]`，大小写敏感）。
fn compile_pattern(pattern: &str) -> Vec<PatToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let n = chars.len();
    let mut out: Vec<PatToken> = Vec::new();
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                if !matches!(out.last(), Some(PatToken::Star)) {
                    out.push(PatToken::Star);
                }
            }
            '?' => out.push(PatToken::Any),
            '[' => {
                let mut j = i;
                if j < n && chars[j] == '!' {
                    j += 1;
                }
                if j < n && chars[j] == ']' {
                    j += 1;
                }
                while j < n && chars[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    out.push(PatToken::Lit('['));
                } else {
                    let stuff: Vec<char> = chars[i..j].to_vec();
                    i = j + 1;
                    if stuff.is_empty() {
                        out.push(PatToken::Class {
                            negate: false,
                            items: Vec::new(),
                            valid: false,
                        });
                    } else {
                        let mut idx = 0usize;
                        let negate = stuff[0] == '!';
                        if negate {
                            idx = 1;
                        }
                        let body: Vec<char> = stuff[idx..].to_vec();
                        if body.is_empty() {
                            out.push(PatToken::Class {
                                negate: false,
                                items: Vec::new(),
                                valid: false,
                            });
                            continue;
                        }
                        let mut items: Vec<ClassItem> = Vec::new();
                        let mut k = 0usize;
                        while k < body.len() {
                            if k + 2 < body.len() && body[k + 1] == '-' {
                                items.push(ClassItem::Range(body[k], body[k + 2]));
                                k += 3;
                            } else if k + 2 == body.len() && body[k + 1] == '-' {
                                items.push(ClassItem::Ch(body[k]));
                                items.push(ClassItem::Ch('-'));
                                k += 2;
                            } else {
                                items.push(ClassItem::Ch(body[k]));
                                k += 1;
                            }
                        }
                        out.push(PatToken::Class {
                            negate,
                            items,
                            valid: true,
                        });
                    }
                }
            }
            other => out.push(PatToken::Lit(other)),
        }
    }
    out
}

fn match_tokens(name: &[char], tokens: &[PatToken], ni: usize, ti: usize) -> bool {
    if ti == tokens.len() {
        return ni == name.len();
    }
    match &tokens[ti] {
        PatToken::Star => {
            for k in ni..=name.len() {
                if match_tokens(name, tokens, k, ti + 1) {
                    return true;
                }
            }
            false
        }
        PatToken::Any => ni < name.len() && match_tokens(name, tokens, ni + 1, ti + 1),
        PatToken::Lit(c) => {
            ni < name.len() && name[ni] == *c && match_tokens(name, tokens, ni + 1, ti + 1)
        }
        PatToken::Class {
            negate,
            items,
            valid,
        } => {
            if !*valid || ni >= name.len() {
                return false;
            }
            let c = name[ni];
            let hit = items.iter().any(|item| match item {
                ClassItem::Ch(x) => *x == c,
                ClassItem::Range(lo, hi) => *lo <= c && c <= *hi,
            });
            let ok = if *negate { !hit } else { hit };
            ok && match_tokens(name, tokens, ni + 1, ti + 1)
        }
    }
}

fn fnmatchcase(name: &str, pattern: &str) -> bool {
    let tokens = compile_pattern(pattern);
    let chars: Vec<char> = name.chars().collect();
    match_tokens(&chars, &tokens, 0, 0)
}

/// gitattributes 模式的**简化**匹配（`*.ext` / 顶层名 / `dir/**` / `/精确路径`）。
pub fn pattern_matches(pattern: &str, path: &str) -> bool {
    let mut pat = pattern;
    if let Some(rest) = pat.strip_prefix('/') {
        pat = rest;
    }
    if let Some(prefix) = pat.strip_suffix("/**") {
        return path.starts_with(&format!("{}/", prefix));
    }
    if !pat.contains('/') {
        let base = path.rsplit('/').next().unwrap_or(path);
        return fnmatchcase(base, pat);
    }
    fnmatchcase(path, pat)
}

/// 命中自定义 merge driver 的路径集合（空集 = 无命中）。
pub fn custom_driver_paths(
    gitattributes_text: Option<&str>,
    paths: &BTreeSet<String>,
) -> BTreeSet<String> {
    let rules = parse_gitattributes(gitattributes_text);
    let mut hit: BTreeSet<String> = BTreeSet::new();
    if rules.is_empty() {
        return hit;
    }
    for path in paths {
        for (pattern, _driver) in &rules {
            if pattern_matches(pattern, path) {
                hit.insert(path.clone());
                break;
            }
        }
    }
    hit
}

pub struct BlobFidelity {
    pub blob_fidelity: JsonValue,
    pub paths_total: i64,
    pub paths_same: i64,
    pub path_only_in_recorded: Vec<String>,
    pub path_only_in_mechanical: Vec<String>,
}

fn blob_map(value: Option<&JsonValue>) -> BTreeMap<String, JsonValue> {
    let mut map: BTreeMap<String, JsonValue> = BTreeMap::new();
    if let Some(JsonValue::Object(pairs)) = value {
        for (k, v) in pairs {
            map.insert(k.clone(), v.clone());
        }
    }
    map
}

/// 旧仓 §4.2：分母 = 两侧都存在的 path（剔除 SKIPPED 路径）。
pub fn blob_fidelity(
    recorded_blobs: Option<&JsonValue>,
    mechanical_blobs: Option<&JsonValue>,
    excluded: &BTreeSet<String>,
) -> BlobFidelity {
    let mut recorded = blob_map(recorded_blobs);
    let mut mechanical = blob_map(mechanical_blobs);
    for path in excluded {
        recorded.remove(path);
        mechanical.remove(path);
    }
    let both: Vec<String> = recorded
        .keys()
        .filter(|k| mechanical.contains_key(*k))
        .cloned()
        .collect();
    let same: Vec<&String> = both
        .iter()
        .filter(|p| py_eq(&recorded[*p], &mechanical[*p]))
        .collect();
    let value = if both.is_empty() {
        JsonValue::Null
    } else {
        JsonValue::Float(py_round(same.len() as f64 / both.len() as f64, 12))
    };
    let only_recorded: Vec<String> = recorded
        .keys()
        .filter(|k| !mechanical.contains_key(*k))
        .cloned()
        .collect();
    let only_mechanical: Vec<String> = mechanical
        .keys()
        .filter(|k| !recorded.contains_key(*k))
        .cloned()
        .collect();
    BlobFidelity {
        blob_fidelity: value,
        paths_total: both.len() as i64,
        paths_same: same.len() as i64,
        path_only_in_recorded: only_recorded,
        path_only_in_mechanical: only_mechanical,
    }
}

pub struct ClassifiedHunks {
    pub smuggled: Vec<Hunk>,
    pub dropped: Vec<Hunk>,
    pub resolution: Vec<Hunk>,
}

/// 按旧仓 §4.3 把 tree diff 的 hunk 三分。
pub fn classify_hunks(
    hunks: &[Hunk],
    excluded_paths: &BTreeSet<String>,
    reintroduced: &mut dyn FnMut(&str, &str) -> Result<bool, OrganError>,
) -> Result<ClassifiedHunks, OrganError> {
    let mut smuggled: Vec<Hunk> = Vec::new();
    let mut dropped: Vec<Hunk> = Vec::new();
    let mut resolution: Vec<Hunk> = Vec::new();
    for hunk in hunks {
        if excluded_paths.contains(&hunk.path) || hunk.binary {
            continue;
        }
        if hunk.has_conflict_marker {
            resolution.push(hunk.clone());
            continue;
        }
        if hunk.lines.iter().any(|line| line.starts_with('+')) {
            smuggled.push(hunk.clone());
            continue;
        }
        let addition = diffparse::hunk_patch_text(&hunk.path, &hunk.lines, true);
        if reintroduced(&hunk.path, &addition)? {
            continue;
        }
        dropped.push(hunk.clone());
    }
    Ok(ClassifiedHunks {
        smuggled,
        dropped,
        resolution,
    })
}

pub struct RenderedHunk {
    pub kind: &'static str,
    pub path: String,
    pub old_range: String,
    pub new_range: String,
}

impl RenderedHunk {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("kind", JsonValue::str(self.kind)),
            ("path", JsonValue::str(self.path.clone())),
            ("old_range", JsonValue::str(self.old_range.clone())),
            ("new_range", JsonValue::str(self.new_range.clone())),
        ])
    }
}

pub fn render_hunk(hunk: &Hunk, kind: &'static str) -> RenderedHunk {
    RenderedHunk {
        kind,
        path: hunk.path.clone(),
        old_range: canonical::range_str(hunk.old_start, hunk.old_count, true),
        new_range: canonical::range_str(hunk.new_start, hunk.new_count, true),
    }
}

/// `as_of` 必须是 `YYYY-MM-DD`。
pub fn validate_as_of(value: Option<&JsonValue>) -> Result<String, OrganError> {
    let raw = match value {
        None | Some(JsonValue::Null) => {
            return Err(OrganError::value_error(
                "as_of 必填（YYYY-MM-DD）：输入层从提交事实推导传入，器官不读时钟",
            ))
        }
        Some(v) => v,
    };
    let text = match raw {
        JsonValue::Str(s) => s.clone(),
        _ => return Err(OrganError::value_error("as_of 必须是 YYYY-MM-DD 字符串")),
    };
    if valid_as_of(&text) {
        Ok(text)
    } else {
        Err(OrganError::value_error(format!(
            "as_of 必须是 YYYY-MM-DD：{}",
            py_repr_str(&text)
        )))
    }
}

fn month_value(token: &str) -> Option<i64> {
    let b = token.as_bytes();
    match b.len() {
        1 => {
            if (b'1'..=b'9').contains(&b[0]) {
                Some((b[0] - b'0') as i64)
            } else {
                None
            }
        }
        2 => {
            let ok = (b[0] == b'1' && (b'0'..=b'2').contains(&b[1]))
                || (b[0] == b'0' && (b'1'..=b'9').contains(&b[1]));
            if ok {
                Some(((b[0] - b'0') * 10 + (b[1] - b'0')) as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn day_value(token: &str) -> Option<i64> {
    let b = token.as_bytes();
    match b.len() {
        1 => {
            if (b'1'..=b'9').contains(&b[0]) {
                Some((b[0] - b'0') as i64)
            } else {
                None
            }
        }
        2 => {
            let ok = (b[0] == b'3' && (b[1] == b'0' || b[1] == b'1'))
                || ((b[0] == b'1' || b[0] == b'2') && b[1].is_ascii_digit())
                || (b[0] == b'0' && (b'1'..=b'9').contains(&b[1]))
                || (b[0] == b' ' && (b'1'..=b'9').contains(&b[1]));
            if ok {
                let d0 = if b[0] == b' ' { 0 } else { b[0] - b'0' };
                Some((d0 * 10 + (b[1] - b'0')) as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn valid_as_of(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 8 {
        return false;
    }
    if !chars[..4].iter().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if chars[4] != '-' {
        return false;
    }
    let year: i64 = chars[..4].iter().collect::<String>().parse().unwrap_or(0);
    let rest = &chars[5..];
    for mlen in [1usize, 2usize] {
        if rest.len() <= mlen {
            continue;
        }
        if rest[mlen] != '-' {
            continue;
        }
        let month_token: String = rest[..mlen].iter().collect();
        let month = match month_value(&month_token) {
            Some(m) => m,
            None => continue,
        };
        let day_rest = &rest[mlen + 1..];
        if day_rest.is_empty() {
            continue;
        }
        let day_token: String = day_rest.iter().collect();
        let day = match day_value(&day_token) {
            Some(d) => d,
            None => continue,
        };
        if !(1..=9999).contains(&year) {
            continue;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if leap {
                    29
                } else {
                    28
                }
            }
            _ => continue,
        };
        if day >= 1 && day <= days {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------- parity
pub struct SideIndex {
    pub by_patchid: BTreeMap<String, Vec<String>>,
    pub by_content: BTreeMap<Vec<String>, Vec<(String, String)>>,
}

/// A 侧索引：`patch_id` → 提交列表 + 内容指纹索引。
pub fn build_side_index(side_facts: &[JsonValue]) -> SideIndex {
    let mut by_patchid: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut by_content: BTreeMap<Vec<String>, Vec<(String, String)>> = BTreeMap::new();
    for fact in side_facts {
        let commit = fact.get("commit").map(py_str).unwrap_or_default();
        let diff_u0 = match fact.get("diff_u0_text") {
            Some(JsonValue::Str(s)) => s.clone(),
            _ => String::new(),
        };
        if let Some(JsonValue::Str(patch)) = fact.get("patch_id") {
            if !patch.is_empty() {
                by_patchid
                    .entry(patch.clone())
                    .or_default()
                    .push(commit.clone());
            }
        }
        for hunk in diffparse::parse_unified_diff(&diff_u0) {
            by_content
                .entry(hunk.lines.clone())
                .or_default()
                .push((hunk.path.clone(), commit.clone()));
        }
    }
    SideIndex {
        by_patchid,
        by_content,
    }
}

/// apply 三态兜底（两个布尔由输入层的 worktree 检查给出）。
pub fn classify_apply(
    reverse_check: bool,
    forward_check: bool,
) -> (&'static str, &'static str, Option<&'static str>) {
    if reverse_check {
        return (STATUS_PRESENT, BASIS_APPLY, Some(NOTE_ALREADY_PRESENT));
    }
    if forward_check {
        return (STATUS_MISSING, BASIS_APPLY, None);
    }
    (STATUS_MODIFIED, BASIS_APPLY, Some(NOTE_PARTIAL))
}

pub struct ParityRow {
    pub commit: String,
    pub subject: JsonValue,
    pub u0_patchid: JsonValue,
    pub status: &'static str,
    pub basis: &'static str,
    pub note: Option<&'static str>,
    pub equivalent_source: Option<String>,
    pub paths: Vec<JsonValue>,
}

impl ParityRow {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("commit", JsonValue::str(self.commit.clone())),
            ("subject", self.subject.clone()),
            ("u0_patchid", self.u0_patchid.clone()),
            ("status", JsonValue::str(self.status)),
            ("basis", JsonValue::str(self.basis)),
            (
                "note",
                match self.note {
                    Some(n) => JsonValue::str(n),
                    None => JsonValue::Null,
                },
            ),
            (
                "equivalent_source",
                match &self.equivalent_source {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("paths", JsonValue::Array(self.paths.clone())),
        ])
    }
}

fn truthy_opt(value: Option<&JsonValue>) -> bool {
    value.map(|v| v.truthy()).unwrap_or(false)
}

/// 同内容落在别的路径 → 只提示（这种候选**仍是** MISSING）。
pub fn other_path_note(
    side_index: &SideIndex,
    diff_u0: &str,
) -> (Option<&'static str>, Option<String>) {
    for hunk in diffparse::parse_unified_diff(diff_u0) {
        if let Some(rows) = side_index.by_content.get(&hunk.lines) {
            for (path, commit) in rows {
                if *path != hunk.path {
                    return (Some(NOTE_OTHER_PATH), Some(commit.clone()));
                }
            }
        }
    }
    (None, None)
}

/// 单个候选 → 三态判定行。
pub fn evaluate_candidate(
    candidate: &JsonValue,
    side_index: &SideIndex,
    apply_fallback: bool,
) -> ParityRow {
    let diff_u0 = match candidate.get("diff_u0_text") {
        Some(JsonValue::Str(s)) => s.clone(),
        _ => String::new(),
    };
    let patch_u0 = candidate
        .get("patch_id")
        .cloned()
        .unwrap_or(JsonValue::Null);

    let mut equivalent_source: Option<String> = None;
    let status: &'static str;
    let basis: &'static str;
    let mut note: Option<&'static str>;
    let matched = match &patch_u0 {
        JsonValue::Str(s) if !s.is_empty() => side_index.by_patchid.get(s).cloned(),
        _ => None,
    };
    if let Some(commits) = matched {
        status = STATUS_PRESENT;
        basis = BASIS_PATCHID;
        note = None;
        equivalent_source = commits.first().cloned();
    } else if !apply_fallback {
        status = STATUS_MODIFIED;
        basis = BASIS_PATCHID;
        note = None;
    } else {
        let apply = candidate.get("apply");
        let available = apply
            .map(|a| a.get("available"))
            .map(|v| v.map(|x| x.truthy()).unwrap_or(false))
            .unwrap_or(false);
        if !available {
            status = STATUS_MODIFIED;
            basis = BASIS_PATCHID;
            note = None;
        } else {
            let reverse_check = truthy_opt(apply.and_then(|a| a.get("reverse_check")));
            let forward_check = truthy_opt(apply.and_then(|a| a.get("forward_check")));
            let got = classify_apply(reverse_check, forward_check);
            status = got.0;
            basis = got.1;
            note = got.2;
        }
    }

    if status != STATUS_PRESENT && note.is_none() {
        let got = other_path_note(side_index, &diff_u0);
        note = got.0;
        equivalent_source = got.1;
    }

    let paths: Vec<JsonValue> = match candidate.get("paths") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };

    ParityRow {
        commit: candidate.get("commit").map(py_str).unwrap_or_default(),
        subject: candidate.get("subject").cloned().unwrap_or(JsonValue::Null),
        u0_patchid: patch_u0,
        status,
        basis,
        note,
        equivalent_source,
        paths,
    }
}

pub fn parity_row_counts(rows: &[ParityRow]) -> JsonValue {
    let present = rows.iter().filter(|r| r.status == STATUS_PRESENT).count();
    let missing = rows.iter().filter(|r| r.status == STATUS_MISSING).count();
    let modified = rows.iter().filter(|r| r.status == STATUS_MODIFIED).count();
    let total = rows.len();
    JsonValue::obj(vec![
        ("candidates", JsonValue::Int(total as i64)),
        ("present", JsonValue::Int(present as i64)),
        ("missing", JsonValue::Int(missing as i64)),
        ("modified", JsonValue::Int(modified as i64)),
        (
            "patch_parity",
            if total == 0 {
                JsonValue::Null
            } else {
                JsonValue::Float(py_round(present as f64 / total as f64, 12))
            },
        ),
    ])
}

// ---------------------------------------------------------------- ledger
/// 正文 → 被回滚 OID 列表（`^This reverts commit` 多行正则）。
pub fn extract_reverted_oids(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in body.split('\n') {
        if let Some(rest) = line.strip_prefix("This reverts commit ") {
            let hex: String = rest
                .chars()
                .take_while(|c| matches!(c, '0'..='9' | 'a'..='f'))
                .take(64)
                .collect();
            if hex.len() >= 7 {
                out.push(hex);
            }
        }
    }
    out
}

pub struct LedgerEntry {
    pub revert_oid: String,
    pub reverted_oid: String,
    pub verified: bool,
    pub status: &'static str,
    pub unavailable: Option<String>,
    pub successor: Option<String>,
    pub original_pid: Option<String>,
    pub with_original: bool,
}

impl LedgerEntry {
    pub fn to_json(&self) -> JsonValue {
        let mut pairs: Vec<(&str, JsonValue)> = vec![
            ("revert_oid", JsonValue::str(self.revert_oid.clone())),
            ("reverted_oid", JsonValue::str(self.reverted_oid.clone())),
            ("verified", JsonValue::Bool(self.verified)),
            ("status", JsonValue::str(self.status)),
            (
                "unavailable",
                match &self.unavailable {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            (
                "successor",
                match &self.successor {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
        ];
        if self.with_original {
            pairs.push((
                "original_pid",
                match &self.original_pid {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ));
        }
        JsonValue::obj(pairs)
    }
}

fn fact_truthy(fact: Option<&JsonValue>, key: &str) -> Option<JsonValue> {
    match fact.and_then(|f| f.get(key)) {
        Some(v) if v.truthy() => Some(v.clone()),
        _ => None,
    }
}

/// 单条 revert 的校验与重放。
pub fn ledger_entry(
    revert_oid: &str,
    body: &str,
    commit_facts: &JsonValue,
    later_facts: &[JsonValue],
    find_object_available: bool,
) -> Option<LedgerEntry> {
    let oids = extract_reverted_oids(body);
    if oids.is_empty() {
        return None;
    }
    let reverted_oid = oids[0].clone();

    let revert_fact = commit_facts.get(revert_oid);
    let reverted_fact = commit_facts.get(&reverted_oid);
    let revert_pid =
        fact_truthy(revert_fact, "u0_patchid").or_else(|| fact_truthy(revert_fact, "patch_id"));
    let reversed_pid = fact_truthy(reverted_fact, "reversed_patch_id");

    let verified = match (&revert_pid, &reversed_pid) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    if !verified {
        return Some(LedgerEntry {
            revert_oid: revert_oid.to_string(),
            reverted_oid,
            verified: false,
            status: STATUS_UNVERIFIED,
            unavailable: None,
            successor: None,
            original_pid: None,
            with_original: false,
        });
    }
    if !find_object_available {
        return Some(LedgerEntry {
            revert_oid: revert_oid.to_string(),
            reverted_oid,
            verified: true,
            status: STATUS_UNVERIFIED,
            unavailable: Some(CAPABILITY_FIND_OBJECT.to_string()),
            successor: None,
            original_pid: None,
            with_original: false,
        });
    }

    let original_pid =
        fact_truthy(reverted_fact, "u0_patchid").or_else(|| fact_truthy(reverted_fact, "patch_id"));
    let mut successor: Option<String> = None;
    if let Some(pid) = &original_pid {
        if let Some(pid_str) = pid.as_str() {
            for fact in later_facts {
                let oid = fact.get("oid").map(py_str).unwrap_or_default();
                if oid == revert_oid {
                    continue;
                }
                if let Some(JsonValue::Str(candidate_pid)) = fact.get("patch_id") {
                    if !candidate_pid.is_empty() && candidate_pid == pid_str {
                        successor = Some(oid);
                        break;
                    }
                }
            }
        }
    }
    let status = if successor.is_some() {
        STATUS_THEN_REDONE
    } else {
        STATUS_NO_SUCCESSOR
    };
    Some(LedgerEntry {
        revert_oid: revert_oid.to_string(),
        reverted_oid,
        verified: true,
        status,
        unavailable: None,
        successor,
        original_pid: original_pid.map(|v| py_str(&v)),
        with_original: true,
    })
}
