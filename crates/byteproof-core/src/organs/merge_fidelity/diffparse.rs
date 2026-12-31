//! unified diff / remerge-diff 解析（1:1 移植自 `merge_fidelity/diffparse.py`）。
//! 只做结构解析，不做任何判定。

pub const LF: char = '\n';
pub const CONFLICT_MARKERS: [&str; 3] = ["<<<<<<<", "=======", ">>>>>>>"];
pub const CONFLICT_NOTE_PREFIX: &str = "remerge CONFLICT";

#[derive(Debug, Clone, PartialEq)]
pub struct Hunk {
    pub path: String,
    pub old_start: i64,
    pub old_count: i64,
    pub new_start: i64,
    pub new_count: i64,
    pub lines: Vec<String>,
    pub has_conflict_marker: bool,
    pub in_conflict_region: bool,
    pub binary: bool,
}

#[derive(Debug, Clone)]
pub struct RemergeEntry {
    pub commit_oid: String,
    #[allow(dead_code)]
    pub parents: Vec<String>,
    pub hunks: Vec<Hunk>,
    #[allow(dead_code)]
    pub conflict_notes: Vec<String>,
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// Python `int(token)`（失败返回 `None`，对应 legacy 的 ValueError 被捕获）。
fn parse_int(token: &str) -> Option<i64> {
    let t = py_strip(token);
    if t.is_empty() {
        return None;
    }
    let mut chars = t.chars().peekable();
    let mut neg = false;
    if let Some(c) = chars.peek() {
        if *c == '+' || *c == '-' {
            neg = *c == '-';
            chars.next();
        }
    }
    let mut acc: i64 = 0;
    let mut digits = 0usize;
    for c in chars {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(10)?;
        acc = acc.wrapping_mul(10).wrapping_add(d as i64);
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(if neg { -acc } else { acc })
}

/// 解析 `@@ -a[,b] +c[,d] @@ [funcname]`，返回 0 基区间。
fn parse_hunk_header(line: &str) -> Option<(i64, i64, i64, i64)> {
    if !line.starts_with("@@") {
        return None;
    }
    let body = &line[2..];
    let marker = body.find("@@")?;
    let spec = py_strip(&body[..marker]);
    let (old_part, new_part) = match spec.find(' ') {
        Some(idx) => (&spec[..idx], &spec[idx + 1..]),
        None => (spec, ""),
    };
    if new_part.is_empty() {
        return None;
    }

    fn pair(token: &str, sign: char) -> Option<(i64, i64)> {
        let mut chars = token.chars();
        let first = chars.next()?;
        if first != sign {
            return None;
        }
        let raw: String = chars.collect();
        let (start_s, count_s) = match raw.find(',') {
            Some(idx) => (raw[..idx].to_string(), raw[idx + 1..].to_string()),
            None => (raw.clone(), String::new()),
        };
        let start = parse_int(&start_s)?;
        let count = if count_s.is_empty() { 1 } else { parse_int(&count_s)? };
        let normalized = if count > 0 { start - 1 } else { start };
        Some((normalized, count))
    }

    let (old_start, old_count) = pair(old_part, '-')?;
    let (new_start, new_count) = pair(py_strip(new_part), '+')?;
    Some((old_start, old_count, new_start, new_count))
}

fn has_conflict_marker(lines: &[String]) -> bool {
    for line in lines {
        let stripped = match line.chars().next() {
            Some('+') | Some('-') | Some(' ') => &line[1..],
            _ => line.as_str(),
        };
        if CONFLICT_MARKERS.iter().any(|m| stripped.starts_with(m)) {
            return true;
        }
    }
    false
}

fn path_from_diff_git(line: &str) -> String {
    let rest = &line["diff --git ".len()..];
    let left = match rest.find(" b/") {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if let Some(stripped) = left.strip_prefix("a/") {
        return stripped.to_string();
    }
    left.to_string()
}

/// 解析一段 unified diff，返回 Hunk 列表。
pub fn parse_unified_diff(text: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut path: Option<String> = None;
    let mut old_range: Option<(i64, i64)> = None;
    let mut new_range: Option<(i64, i64)> = None;
    let mut buf: Vec<String> = Vec::new();
    let mut in_conflict_region = false;
    let mut pending_conflict_region = false;

    macro_rules! flush {
        () => {
            if let (Some(p), Some(o), Some(n)) = (&path, old_range, new_range) {
                hunks.push(Hunk {
                    path: p.clone(),
                    old_start: o.0,
                    old_count: o.1,
                    new_start: n.0,
                    new_count: n.1,
                    lines: buf.clone(),
                    has_conflict_marker: has_conflict_marker(&buf),
                    in_conflict_region,
                    binary: false,
                });
            }
        };
    }

    for line in text.split('\n') {
        if line.starts_with("diff --git ") {
            flush!();
            buf = Vec::new();
            old_range = None;
            new_range = None;
            in_conflict_region = false;
            pending_conflict_region = false;
            path = Some(path_from_diff_git(line));
            continue;
        }
        if path.is_none() {
            continue;
        }
        if line.starts_with(CONFLICT_NOTE_PREFIX) {
            pending_conflict_region = true;
            continue;
        }
        if line.starts_with("@@") {
            flush!();
            buf = Vec::new();
            old_range = None;
            new_range = None;
            in_conflict_region = pending_conflict_region;
            if let Some(parsed) = parse_hunk_header(line) {
                old_range = Some((parsed.0, parsed.1));
                new_range = Some((parsed.2, parsed.3));
            }
            continue;
        }
        if line.starts_with("Binary files ") && line.ends_with(" differ") {
            flush!();
            buf = Vec::new();
            hunks.push(Hunk {
                path: path.clone().unwrap_or_default(),
                old_start: 0,
                old_count: 1,
                new_start: 0,
                new_count: 1,
                lines: Vec::new(),
                has_conflict_marker: false,
                in_conflict_region,
                binary: true,
            });
            old_range = None;
            new_range = None;
            continue;
        }
        match line.chars().next() {
            Some('+') | Some('-') | Some(' ') if old_range.is_some() => {
                buf.push(line.to_string());
                continue;
            }
            _ => {}
        }
        if line.starts_with("\\ No newline at end of file") {
            continue;
        }
        if [
            "index ",
            "--- ",
            "+++ ",
            "old mode",
            "new mode",
            "similarity index",
            "rename ",
            "copy ",
            "deleted file mode",
            "new file mode",
        ]
        .iter()
        .any(|p| line.starts_with(p))
        {
            continue;
        }
    }
    flush!();
    hunks
}

/// 解析 `--format=%H%x00%P` + `--remerge-diff` 的整段输出。
pub fn parse_remerge_log(text: &str) -> Vec<RemergeEntry> {
    let mut entries: Vec<RemergeEntry> = Vec::new();
    let mut oid: Option<String> = None;
    let mut parents: Vec<String> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    macro_rules! flush {
        () => {
            if let Some(current) = &oid {
                entries.push(RemergeEntry {
                    commit_oid: current.clone(),
                    parents: parents.clone(),
                    hunks: parse_unified_diff(&body.join("\n")),
                    conflict_notes: notes.clone(),
                });
            }
        };
    }

    for line in text.split('\n') {
        if line.contains('\u{0}') {
            flush!();
            let idx = line.find('\u{0}').unwrap();
            let head = &line[..idx];
            let rest = &line[idx + 1..];
            oid = Some(py_strip(head).to_string());
            parents = rest
                .split(is_py_space)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            body = Vec::new();
            notes = Vec::new();
            continue;
        }
        if oid.is_none() {
            continue;
        }
        if line.starts_with(CONFLICT_NOTE_PREFIX) {
            notes.push(line.to_string());
        }
        body.push(line.to_string());
    }
    flush!();
    entries
}

/// 把一个 hunk 的内容拼成可喂给 `git patch-id` 的最小 diff 文本。
pub fn hunk_patch_text(path: &str, lines: &[String], reverse: bool) -> String {
    let mut body: Vec<String> = Vec::new();
    for line in lines {
        let mut chars = line.chars();
        let prefix = chars.next();
        let rest: String = chars.collect();
        let mut out_prefix = prefix;
        match prefix {
            Some('+') => {
                if reverse {
                    out_prefix = Some('-');
                }
            }
            Some('-') => {
                if reverse {
                    out_prefix = Some('+');
                }
            }
            _ => {}
        }
        let mut text = String::new();
        if let Some(p) = out_prefix {
            text.push(p);
        }
        text.push_str(&rest);
        body.push(text);
    }
    let header = vec![
        format!("diff --git a/{} b/{}", path, path),
        format!("--- a/{}", path),
        format!("+++ b/{}", path),
        "@@ -1 +1 @@".to_string(),
    ];
    let mut all = header;
    all.extend(body);
    format!("{}{}", all.join("\n"), LF)
}
