//! Organ `merge-fidelity`: Merge 保真度账本。
//!
//! 1:1 port of `src/byteproof/auditors/merge_fidelity/{api,judge,canonical,diffparse}.py`.
//! 三模式 = fidelity / parity / ledger；git 子进程面由 subject 的预抽取事实代替。

mod canonical;
mod diffparse;
mod judge;

use crate::records::{rec, ERROR, INFO, WARN};
use judge::LedgerEntry;
use judge::ParityRow;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;
use std::collections::BTreeSet;

const MODES: [&str; 3] = ["fidelity", "parity", "ledger"];
const DEFAULT_MODE: &str = "fidelity";
const DEFAULT_KINDS: [&str; 2] = ["SMUGGLED", "DROPPED"];
const KIND_SMUGGLED: &str = "SMUGGLED";
const KIND_DROPPED: &str = "DROPPED";
const KIND_RESOLUTION: &str = "RESOLUTION";

fn rule_of_state(state: &str) -> Option<&'static str> {
    match state {
        "SMUGGLED" => Some("mf-smuggled"),
        "DROPPED" => Some("mf-dropped"),
        "RESOLUTION" => Some("mf-resolution"),
        "PRESENT" => Some("mf-parity-present"),
        "MISSING" => Some("mf-parity-missing"),
        "MODIFIED" => Some("mf-parity-modified"),
        "REVERTED_THEN_REDONE" => Some("mf-reverted-then-redone"),
        "REVERTED_NO_SUCCESSOR" => Some("mf-reverted-no-successor"),
        "REVERT_UNVERIFIED" => Some("mf-revert-unverified"),
        "skip-octopus" => Some("mf-skip-octopus"),
        "skip-custom-driver" => Some("mf-skip-custom-driver"),
        "CROSSCHECK_MISMATCH" => Some("mf-warning-crosscheck"),
        "CHERRY_COUNT_MISMATCH" => Some("mf-warning-cherry-count"),
        "PATCHID_UNBOUND" => Some("mf-patchid-unbound"),
        _ => None,
    }
}

fn verdict_of(rule_id: &str) -> &'static str {
    match rule_id {
        "mf-smuggled" | "mf-dropped" | "mf-parity-missing" | "mf-parity-modified" => ERROR,
        "mf-revert-unverified"
        | "mf-warning-crosscheck"
        | "mf-warning-cherry-count"
        | "mf-patchid-unbound" => WARN,
        _ => INFO,
    }
}

fn emit(
    basis: &Basis,
    records: &mut Vec<Record>,
    rule_id: &str,
    path: &str,
    message: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    let verdict = verdict_of(rule_id);
    records.push(rec(basis, rule_id, verdict, message, path, evidence)?);
    Ok(())
}

fn ev(pairs: Vec<(&str, JsonValue)>) -> Vec<(String, JsonValue)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn merge_evidence(target: &mut Vec<(String, JsonValue)>, extra: &[(String, JsonValue)]) {
    for (k, v) in extra {
        if let Some(slot) = target.iter_mut().find(|(key, _)| key == k) {
            slot.1 = v.clone();
        } else {
            target.push((k.clone(), v.clone()));
        }
    }
}

fn head(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn truthy(value: Option<&JsonValue>) -> bool {
    value.map(|v| v.truthy()).unwrap_or(false)
}

fn as_text(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn opt_str(value: Option<&JsonValue>) -> JsonValue {
    match value {
        Some(v) => v.clone(),
        None => JsonValue::Null,
    }
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_value = subject
        .get("mode")
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEFAULT_MODE.to_string()));
    let mode = match &mode_value {
        JsonValue::Str(s) if MODES.contains(&s.as_str()) => s.clone(),
        other => {
            return Err(OrganError::value_error(format!(
                "mode 必须是 {} 之一，实际 {}",
                MODES.join("/"),
                other.py_repr()
            )))
        }
    };
    judge::validate_as_of(subject.get("as_of"))?;

    let mut records: Vec<Record> = Vec::new();
    let report = match mode.as_str() {
        "fidelity" => fidelity(subject, basis, &mut records)?,
        "parity" => parity(subject, basis, &mut records)?,
        _ => ledger(subject, basis, &mut records)?,
    };
    let digest = canonical::digest_of(&report)?;
    let mut report = report;
    report.set("digest", JsonValue::str(digest.clone()));
    let summary = summary_record(&mode, &report, &records, basis)?;
    records.push(summary);
    Ok(records)
}

// ---------------------------------------------------------------- fidelity
enum SkipItem {
    Octopus {
        merge_oid: String,
    },
    CustomDriver {
        merge_oid: String,
        paths: Vec<String>,
    },
}

impl SkipItem {
    fn merge_oid(&self) -> &str {
        match self {
            SkipItem::Octopus { merge_oid } => merge_oid,
            SkipItem::CustomDriver { merge_oid, .. } => merge_oid,
        }
    }
    fn reason(&self) -> &'static str {
        match self {
            SkipItem::Octopus { .. } => "octopus",
            SkipItem::CustomDriver { .. } => "custom_driver",
        }
    }
    fn paths(&self) -> Vec<String> {
        match self {
            SkipItem::Octopus { .. } => Vec::new(),
            SkipItem::CustomDriver { paths, .. } => paths.clone(),
        }
    }
    fn to_json(&self) -> JsonValue {
        let mut pairs: Vec<(&str, JsonValue)> = vec![
            ("merge_oid", JsonValue::str(self.merge_oid().to_string())),
            ("reason", JsonValue::str(self.reason())),
        ];
        if let SkipItem::CustomDriver { paths, .. } = self {
            pairs.push((
                "paths",
                JsonValue::Array(paths.iter().map(|p| JsonValue::str(p.clone())).collect()),
            ));
        }
        JsonValue::obj(pairs)
    }
}

struct WarningItem {
    merge_oid: String,
    code: &'static str,
    orphan: Vec<String>,
}

impl WarningItem {
    fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("merge_oid", JsonValue::str(self.merge_oid.clone())),
            ("code", JsonValue::str(self.code)),
            (
                "payload_paths_not_in_tree_diff",
                JsonValue::Array(
                    self.orphan
                        .iter()
                        .map(|p| JsonValue::str(p.clone()))
                        .collect(),
                ),
            ),
        ])
    }
}

fn fidelity(
    subject: &JsonValue,
    basis: &Basis,
    records: &mut Vec<Record>,
) -> Result<JsonValue, OrganError> {
    let empty_options = JsonValue::Object(Vec::new());
    let options: &JsonValue = match subject.get("options") {
        Some(v) if v.truthy() => v,
        _ => &empty_options,
    };
    let mut wanted: BTreeSet<String> = match options.get("kinds") {
        Some(v) if v.truthy() => match v.as_array() {
            Some(items) => items.iter().map(py_str).collect(),
            None => DEFAULT_KINDS.iter().map(|s| s.to_string()).collect(),
        },
        _ => DEFAULT_KINDS.iter().map(|s| s.to_string()).collect(),
    };
    if truthy(options.get("show_resolution")) {
        wanted.insert(KIND_RESOLUTION.to_string());
    }
    let empty_obj = JsonValue::Object(Vec::new());
    let patch_ids: &JsonValue = match subject.get("patch_ids") {
        Some(v) if v.truthy() => v,
        _ => &empty_obj,
    };
    let later_patch_ids: &JsonValue = match subject.get("later_patch_ids") {
        Some(v) if v.truthy() => v,
        _ => &empty_obj,
    };

    let mut merges_report: Vec<JsonValue> = Vec::new();
    let mut skipped: Vec<SkipItem> = Vec::new();
    let mut warnings: Vec<WarningItem> = Vec::new();
    let mut total_smuggled = 0i64;
    let mut total_dropped = 0i64;
    let mut total_resolution = 0i64;

    let merges: Vec<JsonValue> = match subject.get("merges") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };

    for merge in &merges {
        let oid = merge.get("merge_oid").map(py_str).unwrap_or_default();
        let parents: Vec<JsonValue> = match merge.get("parents") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        if parents.len() > 2 {
            skipped.push(SkipItem::Octopus { merge_oid: oid });
            continue;
        }

        let gitattributes = as_text(merge.get("gitattributes_text"));
        let tree_diff_text = as_text(merge.get("tree_diff_text")).unwrap_or_default();
        let hunks = diffparse::parse_unified_diff(&tree_diff_text);
        let payload_text = as_text(merge.get("payload_text")).unwrap_or_default();
        let mut payload_hunks: Vec<diffparse::Hunk> = Vec::new();
        for entry in diffparse::parse_remerge_log(&payload_text) {
            if entry.commit_oid == oid {
                payload_hunks = entry.hunks.clone();
            }
        }
        let payload_paths: BTreeSet<String> =
            payload_hunks.iter().map(|h| h.path.clone()).collect();

        let mut touched: BTreeSet<String> = hunks.iter().map(|h| h.path.clone()).collect();
        touched.extend(payload_paths.iter().cloned());
        let excluded = judge::custom_driver_paths(gitattributes.as_deref(), &touched);
        if !excluded.is_empty() {
            skipped.push(SkipItem::CustomDriver {
                merge_oid: oid.clone(),
                paths: excluded.iter().cloned().collect(),
            });
        }

        let fidelity_info = judge::blob_fidelity(
            merge.get("recorded_blobs"),
            merge.get("mechanical_blobs"),
            &excluded,
        );

        let mut reintroduced = |path: &str, addition_text: &str| -> Result<bool, OrganError> {
            let text_sha = canonical::sha256_hex(addition_text.as_bytes());
            let pid = match patch_ids.get(&text_sha) {
                Some(v) if !v.is_null() => Some(v.clone()),
                _ => None,
            };
            match pid {
                None => {
                    let message = format!(
                        "重引入探针文本未绑定 patch-id（sha256={}…），保守不排除",
                        head(&text_sha, 12)
                    );
                    emit(
                        basis,
                        records,
                        "mf-patchid-unbound",
                        path,
                        &message,
                        ev(vec![
                            ("kind", JsonValue::str("PATCHID_UNBOUND")),
                            ("sha256", JsonValue::str(text_sha)),
                            ("path", JsonValue::str(path)),
                        ]),
                    )?;
                    Ok(false)
                }
                Some(pid_value) => {
                    let later = match later_patch_ids.get(path) {
                        Some(JsonValue::Array(items)) => items.clone(),
                        _ => Vec::new(),
                    };
                    for later_pid in &later {
                        if later_pid == &pid_value {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
            }
        };

        let classified = judge::classify_hunks(&hunks, &excluded, &mut reintroduced)?;

        let tree_paths: BTreeSet<String> = hunks.iter().map(|h| h.path.clone()).collect();
        let mut orphan: Vec<String> = payload_paths
            .iter()
            .filter(|p| !tree_paths.contains(*p) && !excluded.contains(*p))
            .cloned()
            .collect();
        orphan.sort();
        if !orphan.is_empty() {
            warnings.push(WarningItem {
                merge_oid: oid.clone(),
                code: "CROSSCHECK_MISMATCH",
                orphan,
            });
        }

        let mut listed: Vec<judge::RenderedHunk> = Vec::new();
        for (kind, group) in [
            (KIND_SMUGGLED, &classified.smuggled),
            (KIND_DROPPED, &classified.dropped),
            (KIND_RESOLUTION, &classified.resolution),
        ] {
            if wanted.contains(kind) {
                for hunk in group {
                    listed.push(judge::render_hunk(hunk, kind));
                }
            }
        }

        let counts = JsonValue::obj(vec![
            ("smuggled", JsonValue::Int(classified.smuggled.len() as i64)),
            ("dropped", JsonValue::Int(classified.dropped.len() as i64)),
            (
                "resolution",
                JsonValue::Int(classified.resolution.len() as i64),
            ),
        ]);
        merges_report.push(JsonValue::obj(vec![
            ("merge_oid", JsonValue::str(oid.clone())),
            ("parents", JsonValue::Array(parents.clone())),
            ("merge_base", opt_str(merge.get("merge_base"))),
            ("recorded_tree", opt_str(merge.get("recorded_tree"))),
            ("mechanical_tree", opt_str(merge.get("mechanical_tree"))),
            (
                "mechanical_conflict",
                JsonValue::Bool(truthy(merge.get("mechanical_conflict"))),
            ),
            ("counts", counts),
            (
                "hunks",
                JsonValue::Array(listed.iter().map(|h| h.to_json()).collect()),
            ),
            ("blob_fidelity", fidelity_info.blob_fidelity.clone()),
            ("paths_total", JsonValue::Int(fidelity_info.paths_total)),
            ("paths_same", JsonValue::Int(fidelity_info.paths_same)),
            (
                "path_only_in_recorded",
                JsonValue::Array(
                    fidelity_info
                        .path_only_in_recorded
                        .iter()
                        .map(|p| JsonValue::str(p.clone()))
                        .collect(),
                ),
            ),
            (
                "path_only_in_mechanical",
                JsonValue::Array(
                    fidelity_info
                        .path_only_in_mechanical
                        .iter()
                        .map(|p| JsonValue::str(p.clone()))
                        .collect(),
                ),
            ),
        ]));
        total_smuggled += classified.smuggled.len() as i64;
        total_dropped += classified.dropped.len() as i64;
        total_resolution += classified.resolution.len() as i64;

        for hunk in &listed {
            let fid = canonical::finding_id(&[
                &oid,
                &hunk.path,
                &hunk.old_range,
                &hunk.new_range,
                hunk.kind,
            ])?;
            let rule = rule_of_state(hunk.kind).unwrap_or("mf-smuggled");
            let path = format!("{}:{}:{}", head(&oid, 12), hunk.path, hunk.kind);
            let message = format!(
                "merge {} {} {} ({}..{}) finding={}",
                head(&oid, 12),
                hunk.kind,
                hunk.path,
                hunk.old_range,
                hunk.new_range,
                fid
            );
            emit(
                basis,
                records,
                rule,
                &path,
                &message,
                ev(vec![
                    ("kind", JsonValue::str(hunk.kind)),
                    ("merge_oid", JsonValue::str(oid.clone())),
                    ("finding_id", JsonValue::str(fid)),
                    ("path", JsonValue::str(hunk.path.clone())),
                    ("old_range", JsonValue::str(hunk.old_range.clone())),
                    ("new_range", JsonValue::str(hunk.new_range.clone())),
                ]),
            )?;
        }
    }

    for item in &skipped {
        let rule = if item.reason() == "custom_driver" {
            "mf-skip-custom-driver"
        } else {
            "mf-skip-octopus"
        };
        let paths = item.paths();
        let suffix = if paths.is_empty() {
            String::new()
        } else {
            format!(" {}", paths.join(", "))
        };
        let message = format!("{}: {}{}", item.merge_oid(), item.reason(), suffix);
        let path = item.merge_oid().to_string();
        emit(
            basis,
            records,
            rule,
            &path,
            &message,
            ev(vec![
                ("kind", JsonValue::str(item.reason())),
                ("merge_oid", JsonValue::str(item.merge_oid().to_string())),
                (
                    "paths",
                    JsonValue::Array(paths.iter().map(|p| JsonValue::str(p.clone())).collect()),
                ),
            ]),
        )?;
    }
    for item in &warnings {
        let rule = rule_of_state(item.code).unwrap_or("mf-warning-crosscheck");
        let message = format!("{}: {}", item.merge_oid, item.code);
        let mut evidence = ev(vec![("kind", JsonValue::str(item.code))]);
        merge_evidence(
            &mut evidence,
            &ev(vec![
                ("merge_oid", JsonValue::str(item.merge_oid.clone())),
                ("code", JsonValue::str(item.code)),
                (
                    "payload_paths_not_in_tree_diff",
                    JsonValue::Array(
                        item.orphan
                            .iter()
                            .map(|p| JsonValue::str(p.clone()))
                            .collect(),
                    ),
                ),
            ]),
        );
        emit(basis, records, rule, &item.merge_oid, &message, evidence)?;
    }

    let octopus_count = skipped.iter().filter(|s| s.reason() == "octopus").count() as i64;
    let summary = JsonValue::obj(vec![
        (
            "merges_total",
            JsonValue::Int(merges_report.len() as i64 + octopus_count),
        ),
        ("merges_scanned", JsonValue::Int(merges_report.len() as i64)),
        ("smuggled", JsonValue::Int(total_smuggled)),
        ("dropped", JsonValue::Int(total_dropped)),
        ("resolution", JsonValue::Int(total_resolution)),
        ("skipped", JsonValue::Int(skipped.len() as i64)),
    ]);

    Ok(JsonValue::obj(vec![
        ("module", JsonValue::str(MODES[0])),
        ("as_of", opt_str(subject.get("as_of"))),
        (
            "kinds",
            JsonValue::Array(wanted.iter().map(|k| JsonValue::str(k.clone())).collect()),
        ),
        ("merges", JsonValue::Array(merges_report)),
        (
            "skipped",
            JsonValue::Array(skipped.iter().map(|s| s.to_json()).collect()),
        ),
        (
            "warnings",
            JsonValue::Array(warnings.iter().map(|w| w.to_json()).collect()),
        ),
        ("summary", summary),
    ]))
}

// ---------------------------------------------------------------- parity
fn parity(
    subject: &JsonValue,
    basis: &Basis,
    records: &mut Vec<Record>,
) -> Result<JsonValue, OrganError> {
    let empty_options = JsonValue::Object(Vec::new());
    let options: &JsonValue = match subject.get("options") {
        Some(v) if v.truthy() => v,
        _ => &empty_options,
    };
    let apply_fallback = match options.get("apply_fallback") {
        Some(v) => v.truthy(),
        None => true,
    };
    let side: Vec<JsonValue> = match subject.get("side") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let side_index = judge::build_side_index(&side);
    let candidates: Vec<JsonValue> = match subject.get("candidates") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let mut rows: Vec<ParityRow> = Vec::new();
    for candidate in &candidates {
        rows.push(judge::evaluate_candidate(
            candidate,
            &side_index,
            apply_fallback,
        ));
    }
    let counts = judge::parity_row_counts(&rows);
    let warnings: Vec<JsonValue> = match subject.get("warnings") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };

    for row in &rows {
        let kind = format!("PARITY_{}", row.status);
        let rule = rule_of_state(row.status).unwrap_or("mf-parity-present");
        let first_path = match row.paths.first() {
            Some(JsonValue::Str(s)) => s.clone(),
            Some(other) => py_str(other),
            None => "-".to_string(),
        };
        let fid = canonical::finding_id(&[&row.commit, &first_path, "-", "-", &kind])?;
        let path = format!("{}:{}", head(&row.commit, 12), row.status);
        let note_text = match row.note {
            Some(n) => n.to_string(),
            None => "None".to_string(),
        };
        let message = format!(
            "parity {} {} (patchid={}, basis={}, note={}) finding={}",
            head(&row.commit, 12),
            row.status,
            py_str(&row.u0_patchid),
            row.basis,
            note_text,
            fid
        );
        emit(
            basis,
            records,
            rule,
            &path,
            &message,
            ev(vec![
                ("kind", JsonValue::str(kind)),
                ("commit_oid", JsonValue::str(row.commit.clone())),
                ("finding_id", JsonValue::str(fid)),
                ("status", JsonValue::str(row.status)),
                ("basis", JsonValue::str(row.basis)),
                (
                    "note",
                    match row.note {
                        Some(n) => JsonValue::str(n),
                        None => JsonValue::Null,
                    },
                ),
                ("paths", JsonValue::Array(row.paths.clone())),
            ]),
        )?;
    }
    for item in &warnings {
        let code = item.get("code").cloned().unwrap_or(JsonValue::Null);
        let rule = match code.as_str() {
            Some("CROSSCHECK_MISMATCH") => "mf-warning-crosscheck",
            _ => "mf-warning-cherry-count",
        };
        let code_text = match &code {
            JsonValue::Null => "None".to_string(),
            other => py_str(other),
        };
        let message = format!("crosscheck: {}", code_text);
        let mut evidence = ev(vec![("kind", code.clone())]);
        if let Some(pairs) = item.as_object() {
            merge_evidence(&mut evidence, pairs);
        }
        emit(basis, records, rule, "crosscheck", &message, evidence)?;
    }

    let worktree = match subject.get("worktree") {
        Some(v) if v.truthy() => v.clone(),
        _ => JsonValue::obj(vec![
            ("created", JsonValue::Bool(false)),
            ("reason", JsonValue::Null),
        ]),
    };
    let mut report_pairs: Vec<(String, JsonValue)> = vec![
        ("module".to_string(), JsonValue::str("parity")),
        ("as_of".to_string(), opt_str(subject.get("as_of"))),
        (
            "apply_fallback".to_string(),
            JsonValue::Bool(apply_fallback),
        ),
        (
            "commits".to_string(),
            JsonValue::Array(rows.iter().map(|r| r.to_json()).collect()),
        ),
        ("worktree".to_string(), worktree),
        ("warnings".to_string(), JsonValue::Array(warnings.clone())),
    ];
    if let Some(pairs) = counts.as_object() {
        report_pairs.extend(pairs.iter().cloned());
    }
    Ok(JsonValue::Object(report_pairs))
}

// ---------------------------------------------------------------- ledger
fn ledger(
    subject: &JsonValue,
    basis: &Basis,
    records: &mut Vec<Record>,
) -> Result<JsonValue, OrganError> {
    let empty_obj = JsonValue::Object(Vec::new());
    let commit_facts: &JsonValue = match subject.get("commit_facts") {
        Some(v) if v.truthy() => v,
        _ => &empty_obj,
    };
    let later_facts: Vec<JsonValue> = match subject.get("later_facts") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let find_object_available = truthy(subject.get("find_object_available"));
    let chunks: Vec<JsonValue> = match subject.get("revert_bodies") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let mut entries: Vec<LedgerEntry> = Vec::new();
    for chunk in &chunks {
        let oid = as_text(chunk.get("oid")).unwrap_or_default();
        let body = as_text(chunk.get("body")).unwrap_or_default();
        if let Some(entry) = judge::ledger_entry(
            &oid,
            &body,
            commit_facts,
            &later_facts,
            find_object_available,
        ) {
            entries.push(entry);
        }
    }
    for entry in &entries {
        let rule = rule_of_state(entry.status).unwrap_or("mf-revert-unverified");
        let path = head(&entry.revert_oid, 12);
        let unavailable_suffix = match &entry.unavailable {
            Some(u) => format!("; unavailable={}", u),
            None => String::new(),
        };
        let message = format!(
            "revert {} → {}（verified={}{}）",
            head(&entry.revert_oid, 12),
            entry.status,
            if entry.verified { "True" } else { "False" },
            unavailable_suffix
        );
        emit(
            basis,
            records,
            rule,
            &path,
            &message,
            ev(vec![
                ("kind", JsonValue::str(entry.status)),
                ("revert_oid", JsonValue::str(entry.revert_oid.clone())),
                ("reverted_oid", JsonValue::str(entry.reverted_oid.clone())),
                ("verified", JsonValue::Bool(entry.verified)),
                (
                    "unavailable",
                    match &entry.unavailable {
                        Some(u) => JsonValue::str(u.clone()),
                        None => JsonValue::Null,
                    },
                ),
                (
                    "successor",
                    match &entry.successor {
                        Some(s) => JsonValue::str(s.clone()),
                        None => JsonValue::Null,
                    },
                ),
            ]),
        )?;
    }
    Ok(JsonValue::obj(vec![
        ("module", JsonValue::str("ledger")),
        ("as_of", opt_str(subject.get("as_of"))),
        (
            "reverts",
            JsonValue::Array(entries.iter().map(|e| e.to_json()).collect()),
        ),
        (
            "find_object_available",
            JsonValue::Bool(find_object_available),
        ),
    ]))
}

// ---------------------------------------------------------------- summary
fn summary_record(
    mode: &str,
    report: &JsonValue,
    records: &[Record],
    basis: &Basis,
) -> Result<Record, OrganError> {
    let errors = records.iter().filter(|r| r.verdict == ERROR).count();
    let warns = records.iter().filter(|r| r.verdict == WARN).count();
    let infos = records.iter().filter(|r| r.verdict == INFO).count();
    let summary = match mode {
        "fidelity" => match report.get("summary") {
            Some(v) if v.truthy() => v.clone(),
            _ => JsonValue::Object(Vec::new()),
        },
        "parity" => JsonValue::obj(vec![
            ("candidates", opt_str(report.get("candidates"))),
            ("present", opt_str(report.get("present"))),
            ("missing", opt_str(report.get("missing"))),
            ("modified", opt_str(report.get("modified"))),
            ("patch_parity", opt_str(report.get("patch_parity"))),
        ]),
        _ => {
            let count = match report.get("reverts") {
                Some(JsonValue::Array(items)) => items.len() as i64,
                _ => 0,
            };
            JsonValue::obj(vec![("reverts", JsonValue::Int(count))])
        }
    };
    let message = format!(
        "mode={}：error={} warn={} info={}",
        mode, errors, warns, infos
    );
    let evidence = ev(vec![
        ("mode", JsonValue::str(mode)),
        ("error", JsonValue::Int(errors as i64)),
        ("warn", JsonValue::Int(warns as i64)),
        ("info", JsonValue::Int(infos as i64)),
        ("summary", summary),
        ("report_digest", opt_str(report.get("digest"))),
    ]);
    rec(basis, "mf-summary", INFO, &message, "summary", evidence)
}
