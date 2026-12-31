//! Organ `mojibake-forensics`: decoded-bad text / byte artifacts -> defect ledger.
//!
//! 1:1 port of `src/byteproof/auditors/mojibake_forensics/{spec,audit,chain,probe}.py`.
//! Five modes on `subject.mode`:
//!
//! * `attr`    - bounded candidate set + three-layer scoring + relative share intervals;
//! * `explain` - step-by-step replay of the ranked candidates + first divergence;
//! * `recover` - five irreversible triage classes first, then pinned `pick` replay;
//! * `file`    - raw byte diagnostics (BOM / UTF-16 misalignment / ZIP names / CSV);
//! * `scan`    - per-file, per-non-blank-line CI gate (new / baselined / stale).
//!
//! The codec layer lives in `mojibake_forensics/codec.rs` (tables generated from
//! the legacy Python codecs), the chain search in `.../chain.rs`, byte probing in
//! `.../probe.rs`.

mod chain;
mod codec;
mod probe;
pub(crate) mod pyrepr;

use crate::records::{ev, rec, ERROR, INFO, WARN};
use chain::Search;
use codec::Codec;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;
use pyrepr::{py_repr_str, py_repr_value};
use std::collections::{BTreeSet, HashMap, HashSet};

const MODES: [&str; 5] = ["attr", "explain", "recover", "file", "scan"];

const STATUS_NO_CANDIDATE: &str = "no_candidate";
const STATUS_RECOVERED: &str = "recovered";
const STATUS_LOST: &str = "lost";
const STATUS_NOT_MOJIBAKE: &str = "not_mojibake";

const REASON_REPLACEMENT_CHAR: &str = "replacement_char";
const REASON_KUN_JIN_KAO: &str = "kun_jin_kao";
const REASON_MSVC_FILL: &str = "msvc_fill";
const REASON_ENCODE_TRUNCATED: &str = "encode_truncated";
const REASON_VERIFY_FAILED: &str = "verify_failed";
const REASON_NO_CANDIDATE: &str = "no_candidate";

const INPUT_READABILITY_BELOW: f64 = 0.5;
const CANDIDATE_READABILITY_AT_LEAST: f64 = 0.8;
const READABILITY_GAIN_AT_LEAST: f64 = 0.3;

const RULE_ATTR_CANDIDATE: &str = "mf-attr-candidate";
const RULE_ATTR_NO_CANDIDATE: &str = "mf-attr-no-candidate";
const RULE_ATTR_CONFIDENCE_DEGENERATE: &str = "mf-attr-confidence-degenerate";
const RULE_ATTR_SINGLE_CANDIDATE: &str = "mf-attr-single-candidate";
const RULE_ATTR_TRUNCATED: &str = "mf-attr-truncated";
const RULE_EXPLAIN_VERIFY: &str = "mf-explain-verify";
const RULE_EXPLAIN_VERIFY_FAILED: &str = "mf-explain-verify-failed";
const RULE_EXPLAIN_DIVERGENCE: &str = "mf-explain-divergence";
const RULE_RECOVER_RECOVERED: &str = "mf-recover-recovered";
const RULE_RECOVER_LOST: &str = "mf-recover-lost";
const RULE_RECOVER_NOT_MOJIBAKE: &str = "mf-recover-not-mojibake";
const RULE_RECOVER_NO_CANDIDATE: &str = "mf-recover-no-candidate";
const RULE_FILE_BOM: &str = "mf-file-bom";
const RULE_FILE_BOM_CONFLICT: &str = "mf-file-bom-conflict";
const RULE_FILE_UTF16_MISALIGNMENT: &str = "mf-file-utf16-misalignment";
const RULE_FILE_ZIP_NAME: &str = "mf-file-zip-name";
const RULE_FILE_ZIP_NAME_AMBIGUOUS: &str = "mf-file-zip-name-ambiguous";
const RULE_FILE_CSV_CANDIDATE: &str = "mf-file-csv-candidate";
const RULE_SCAN_NEW: &str = "mf-scan-new";
const RULE_SCAN_BASELINED: &str = "mf-scan-baselined";
const RULE_SCAN_STALE: &str = "mf-scan-stale";
const RULE_SCAN_CLEAN: &str = "mf-scan-clean";

fn verdict_of(rule_id: &str) -> &'static str {
    match rule_id {
        RULE_ATTR_CANDIDATE => INFO,
        RULE_ATTR_NO_CANDIDATE => ERROR,
        RULE_ATTR_CONFIDENCE_DEGENERATE => WARN,
        RULE_ATTR_SINGLE_CANDIDATE => INFO,
        RULE_ATTR_TRUNCATED => INFO,
        RULE_EXPLAIN_VERIFY => INFO,
        RULE_EXPLAIN_VERIFY_FAILED => ERROR,
        RULE_EXPLAIN_DIVERGENCE => INFO,
        RULE_RECOVER_RECOVERED => INFO,
        RULE_RECOVER_LOST => ERROR,
        RULE_RECOVER_NOT_MOJIBAKE => ERROR,
        RULE_RECOVER_NO_CANDIDATE => ERROR,
        RULE_FILE_BOM => INFO,
        RULE_FILE_BOM_CONFLICT => WARN,
        RULE_FILE_UTF16_MISALIGNMENT => WARN,
        RULE_FILE_ZIP_NAME => INFO,
        RULE_FILE_ZIP_NAME_AMBIGUOUS => WARN,
        RULE_FILE_CSV_CANDIDATE => INFO,
        RULE_SCAN_NEW => ERROR,
        RULE_SCAN_BASELINED => INFO,
        RULE_SCAN_STALE => WARN,
        RULE_SCAN_CLEAN => INFO,
        _ => INFO,
    }
}

fn add(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    message: String,
    path: &str,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    records.push(rec(
        basis,
        rule_id,
        verdict_of(rule_id),
        &message,
        path,
        evidence,
    )?);
    Ok(())
}

// ------------------------------------------------------------------ subject helpers

fn require_text(subject: &JsonValue) -> Result<&str, OrganError> {
    match subject.get("text").and_then(|v| v.as_str()) {
        Some(text) => {
            if text.is_empty() {
                Err(OrganError::value_error(
                    "subject.text 为空，没有可归因的字符",
                ))
            } else {
                Ok(text)
            }
        }
        None => {
            let mode = match subject.get("mode") {
                Some(v) => py_str(v),
                None => "None".to_string(),
            };
            Err(OrganError::value_error(format!(
                "mode={} 需要 subject.text（已解码字符串）",
                mode
            )))
        }
    }
}

fn codec_list_names(subject: &JsonValue, field: &str) -> Result<Option<Vec<String>>, OrganError> {
    match subject.get(field) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(s) => names.push(s.to_string()),
                    None => {
                        return Err(OrganError::value_error(format!(
                            "subject.{} 必须是字符串数组",
                            field
                        )))
                    }
                }
            }
            Ok(Some(names))
        }
        Some(_) => Err(OrganError::value_error(format!(
            "subject.{} 必须是字符串数组",
            field
        ))),
    }
}

fn check_subset(names: &[String], allowed: &[Codec], field: &str) -> Result<(), OrganError> {
    let mut unknown: Vec<&str> = names
        .iter()
        .filter(|n| !allowed.iter().any(|c| c.name() == n.as_str()))
        .map(|n| n.as_str())
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(OrganError::value_error(format!(
            "{} 含冻结集合之外的编码名：{}（只允许在冻结集合内收窄，不能新增）",
            field,
            unknown.join(", ")
        )));
    }
    Ok(())
}

fn to_codecs(names: &[String]) -> Vec<Codec> {
    names.iter().filter_map(|n| Codec::from_name(n)).collect()
}

/// `chain.search(text, encoders=_codec_list(..), decoders=_codec_list(..))`.
fn run_search(subject: &JsonValue, text: &str) -> Result<Search, OrganError> {
    let enc_names = codec_list_names(subject, "source_enc")?;
    let dec_names = codec_list_names(subject, "target_enc")?;
    let enc_storage: Vec<Codec>;
    let dec_storage: Vec<Codec>;
    let encs: &[Codec] = match &enc_names {
        None => &codec::DEFAULT_ENCODERS,
        Some(names) => {
            check_subset(names, &codec::DEFAULT_ENCODERS, "source_enc")?;
            enc_storage = to_codecs(names);
            &enc_storage
        }
    };
    let decs: &[Codec] = match &dec_names {
        None => &codec::DEFAULT_DECODERS,
        Some(names) => {
            check_subset(names, &codec::DEFAULT_DECODERS, "target_enc")?;
            dec_storage = to_codecs(names);
            &dec_storage
        }
    };
    Ok(chain::search(text, encs, decs))
}

fn positive_int(
    subject: &JsonValue,
    field: &str,
    default: Option<i64>,
) -> Result<Option<i64>, OrganError> {
    let owned_default;
    let value: Option<&JsonValue> = match subject.get(field) {
        Some(v) => Some(v),
        None => match default {
            Some(d) => {
                owned_default = JsonValue::Int(d);
                Some(&owned_default)
            }
            None => None,
        },
    };
    match value {
        None => Ok(None),
        Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Int(n)) if *n >= 1 => Ok(Some(*n)),
        Some(_) => Err(OrganError::value_error(format!(
            "subject.{} 必须是 >= 1 的整数",
            field
        ))),
    }
}

fn confidence_label(note: &str) -> &str {
    if note == "single_candidate_in_bounded_search" {
        return "有界搜索里只有一条无损候选，区间恒为 1.0（不代表唯一真相）";
    }
    if note == "no_positive_score" {
        return "全部候选总分 <= 0，份额区间不可定义（不编造分布）";
    }
    note
}

fn py_repr_opt(v: Option<&str>) -> String {
    match v {
        Some(s) => py_repr_str(s),
        None => "None".to_string(),
    }
}

// ------------------------------------------------------------------ attr

fn attr_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let text = require_text(subject)?;
    let top = positive_int(subject, "top", Some(chain::DEFAULT_TOP as i64))?;
    let search = run_search(subject, text)?;
    let (intervals, note) = chain::confidence(&search.ranked);
    let mut records: Vec<Record> = Vec::new();
    let total = search.ranked.len();

    if total == 0 {
        add(
            &mut records,
            basis,
            RULE_ATTR_NO_CANDIDATE,
            "冻结编码集合与链深上限内没有无损候选（不返回空列表冒充成功）".to_string(),
            "candidates",
            ev(vec![
                ("status", JsonValue::str(STATUS_NO_CANDIDATE)),
                ("total_candidates", JsonValue::Int(0)),
                ("total_chains", JsonValue::Int(search.total_chains as i64)),
                ("max_depth", JsonValue::Int(chain::MAX_DEPTH as i64)),
                (
                    "notes",
                    JsonValue::arr(vec![JsonValue::str("depth_limit_reached")]),
                ),
            ]),
        )?;
        return Ok(records);
    }

    let shown = match top {
        Some(t) => (t as usize).min(total),
        None => total,
    };
    for (index, entry) in search.ranked.iter().take(shown).enumerate() {
        let rank = index + 1;
        let result = search.result(entry);
        let path_string = entry.path_string();
        let message = format!(
            "有界候选：{}（路径 {}，链深 {}）",
            py_repr_str(result),
            path_string,
            entry.depth
        );
        let confidence = match &intervals[index] {
            Some((lower, upper)) => JsonValue::obj(vec![
                ("lower", JsonValue::Float(*lower)),
                ("upper", JsonValue::Float(*upper)),
            ]),
            None => JsonValue::Null,
        };
        let evidence = ev(vec![
            ("rank", JsonValue::Int(rank as i64)),
            ("result", JsonValue::str(result)),
            ("path", entry.path_json()),
            ("path_string", JsonValue::str(path_string)),
            ("depth", JsonValue::Int(entry.depth as i64)),
            (
                "score",
                JsonValue::obj(vec![
                    ("readability", JsonValue::Float(entry.readability)),
                    ("depth", JsonValue::Float(entry.depth_score)),
                    ("language", JsonValue::Float(0.0)),
                    ("total", JsonValue::Float(entry.total)),
                ]),
            ),
            ("confidence", confidence),
            (
                "note",
                match note {
                    Some(n) => JsonValue::str(n),
                    None => JsonValue::Null,
                },
            ),
        ]);
        add(
            &mut records,
            basis,
            RULE_ATTR_CANDIDATE,
            message,
            &format!("candidates[{}]", rank),
            evidence,
        )?;
    }

    match note {
        Some("no_positive_score") => {
            add(
                &mut records,
                basis,
                RULE_ATTR_CONFIDENCE_DEGENERATE,
                confidence_label("no_positive_score").to_string(),
                "confidence",
                ev(vec![
                    ("note", JsonValue::str("no_positive_score")),
                    ("total_candidates", JsonValue::Int(total as i64)),
                ]),
            )?;
        }
        Some("single_candidate_in_bounded_search") => {
            add(
                &mut records,
                basis,
                RULE_ATTR_SINGLE_CANDIDATE,
                confidence_label("single_candidate_in_bounded_search").to_string(),
                "confidence",
                ev(vec![
                    ("note", JsonValue::str("single_candidate_in_bounded_search")),
                    ("total_candidates", JsonValue::Int(total as i64)),
                ]),
            )?;
        }
        _ => {}
    }

    if let Some(t) = top {
        if total > t as usize {
            add(
                &mut records,
                basis,
                RULE_ATTR_TRUNCATED,
                format!("只展示前 {} 条；完整候选数 {}，不受 --top 影响", t, total),
                "candidates",
                ev(vec![
                    ("shown", JsonValue::Int(t)),
                    ("total_candidates", JsonValue::Int(total as i64)),
                    ("total_chains", JsonValue::Int(search.total_chains as i64)),
                ]),
            )?;
        }
    }
    Ok(records)
}

// ------------------------------------------------------------------ explain

fn steps_json(replay: &chain::Replay) -> JsonValue {
    JsonValue::arr(replay.steps.iter().map(|s| s.json.clone()).collect())
}

fn explain_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let text = require_text(subject)?;
    let search = run_search(subject, text)?;
    let mut records: Vec<Record> = Vec::new();
    if search.ranked.is_empty() {
        add(
            &mut records,
            basis,
            RULE_ATTR_NO_CANDIDATE,
            "没有可重放的候选（explain 不会重新枚举，也不会伪造证明）".to_string(),
            "candidates",
            ev(vec![
                ("status", JsonValue::str(STATUS_NO_CANDIDATE)),
                ("total_chains", JsonValue::Int(search.total_chains as i64)),
            ]),
        )?;
        return Ok(records);
    }

    let all_candidates = subject.get("all").map(|v| v.truthy()).unwrap_or(false);
    let mut vs: Option<i64> = None;
    if let Some(v) = subject.get("vs") {
        if !v.is_null() {
            vs = positive_int(subject, "vs", None)?;
        }
    }
    if all_candidates && vs.is_some() {
        return Err(OrganError::value_error(
            "mode=explain 的 all=true 与 vs 互斥（与旧仓 --vs 只配 --pick 一致）",
        ));
    }

    let n = search.ranked.len();
    let picked: Vec<usize> = if all_candidates {
        (1..=n).collect()
    } else {
        let pick = positive_int(subject, "pick", Some(1))?;
        let pick = match pick {
            Some(p) => p,
            None => return Err(OrganError::value_error("subject.pick 必须是 >= 1 的整数")),
        };
        if pick as usize > n {
            return Err(OrganError::value_error(format!(
                "subject.pick={} 越界（候选数 {}）；先看 attr 的候选集",
                pick, n
            )));
        }
        vec![pick as usize]
    };

    let mut first_replay: Option<chain::Replay> = None;
    for &rank in &picked {
        let entry = &search.ranked[rank - 1];
        let replayed = chain::replay_chain(text, entry.depth, &entry.path);
        let result = search.result(entry);
        let path_string = entry.path_string();
        if replayed.verify && replayed.output.as_deref() == Some(result) {
            let message = format!(
                "逐步复算通过：{} 经 {} 可达（链深 {}）",
                py_repr_str(result),
                path_string,
                entry.depth
            );
            let evidence = ev(vec![
                ("rank", JsonValue::Int(rank as i64)),
                ("result", JsonValue::str(result)),
                ("path_string", JsonValue::str(path_string)),
                ("depth", JsonValue::Int(entry.depth as i64)),
                ("verify", JsonValue::Bool(true)),
                ("steps", steps_json(&replayed)),
            ]);
            add(
                &mut records,
                basis,
                RULE_EXPLAIN_VERIFY,
                message,
                &format!("proofs[{}]", rank),
                evidence,
            )?;
        } else {
            let failed = match replayed.failed_step {
                Some(f) => f.to_string(),
                None => "None".to_string(),
            };
            let message = format!(
                "逐步复算失败：第一个不一致处是第 {} 步（证明不可采信）",
                failed
            );
            let evidence = ev(vec![
                ("rank", JsonValue::Int(rank as i64)),
                ("result", JsonValue::str(result)),
                ("path_string", JsonValue::str(path_string)),
                ("verify", JsonValue::Bool(false)),
                (
                    "failed_step",
                    match replayed.failed_step {
                        Some(f) => JsonValue::Int(f as i64),
                        None => JsonValue::Null,
                    },
                ),
                ("steps", steps_json(&replayed)),
            ]);
            add(
                &mut records,
                basis,
                RULE_EXPLAIN_VERIFY_FAILED,
                message,
                &format!("proofs[{}].step[{}]", rank, failed),
                evidence,
            )?;
        }
        if first_replay.is_none() {
            first_replay = Some(replayed);
        }
    }

    if !all_candidates {
        let rank = picked[0];
        let proof = first_replay.expect("picked[0] was replayed");
        let other: Option<i64>;
        match vs {
            None => {
                if n < 2 {
                    other = None;
                } else {
                    other = Some(if rank == 1 { 2 } else { 1 });
                }
            }
            Some(v) => {
                if v as usize > n {
                    return Err(OrganError::value_error(format!(
                        "subject.vs={} 越界（候选数 {}）",
                        v, n
                    )));
                }
                other = Some(v);
            }
        }
        match other {
            None => {
                add(
                    &mut records,
                    basis,
                    RULE_EXPLAIN_DIVERGENCE,
                    "候选不足两条，没有可对照的分叉点".to_string(),
                    "divergence",
                    ev(vec![
                        ("note", JsonValue::str("no_second_candidate")),
                        ("vs_rank", JsonValue::Null),
                    ]),
                )?;
            }
            Some(o) => {
                if o == rank as i64 {
                    return Err(OrganError::value_error("subject.vs 不能等于 subject.pick"));
                }
                let other_entry = &search.ranked[o as usize - 1];
                let other_replay = chain::replay_chain(text, other_entry.depth, &other_entry.path);
                let divergence = chain::compare_proofs(
                    &proof,
                    &other_replay,
                    o as usize,
                    search.result(other_entry),
                    &other_entry.path_string(),
                );
                let statement = divergence
                    .get("statement")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let evidence = divergence
                    .as_object()
                    .map(|pairs| pairs.to_vec())
                    .unwrap_or_default();
                add(
                    &mut records,
                    basis,
                    RULE_EXPLAIN_DIVERGENCE,
                    format!("与候选 {} 的第一处差异：{}", o, statement),
                    "divergence",
                    evidence,
                )?;
            }
        }
    }
    Ok(records)
}

// ------------------------------------------------------------------ recover

fn find_char_seq(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn triage(
    text: &str,
) -> Option<(
    &'static str,
    &'static str,
    Option<JsonValue>,
    Vec<&'static str>,
)> {
    let chars: Vec<char> = text.chars().collect();

    if let Some(offset) = chars.iter().position(|&c| c == '\u{FFFD}') {
        let loss = JsonValue::obj(vec![
            ("step", JsonValue::str("decode")),
            ("offset", JsonValue::Int(offset as i64)),
            ("replaced_with", JsonValue::str("U+FFFD")),
            ("cause", JsonValue::str("errors=replace")),
        ]);
        return Some((
            STATUS_LOST,
            REASON_REPLACEMENT_CHAR,
            Some(loss),
            vec!["no_invented_characters"],
        ));
    }

    const KUN_JIN_KAO: [char; 3] = ['\u{951f}', '\u{65a4}', '\u{62f7}'];
    if let Some(offset) = find_char_seq(&chars, &KUN_JIN_KAO) {
        let mut repeat = 1usize;
        let mut cursor = offset + 3;
        while cursor + 3 <= chars.len() && chars[cursor..cursor + 3] == KUN_JIN_KAO {
            repeat += 1;
            cursor += 3;
        }
        let loss = JsonValue::obj(vec![
            ("step", JsonValue::str("decode")),
            ("codec", JsonValue::str("gbk")),
            ("offset", JsonValue::Int(offset as i64)),
            ("repeat", JsonValue::Int(repeat as i64)),
            ("bytes_hex", JsonValue::str("EF BF BD")),
            ("replaced_with", JsonValue::str("U+FFFD")),
            (
                "cause",
                JsonValue::str("errors=replace bytes misread as gbk"),
            ),
        ]);
        return Some((
            STATUS_LOST,
            REASON_KUN_JIN_KAO,
            Some(loss),
            vec!["no_invented_characters"],
        ));
    }

    if text.contains("烫烫烫") || text.contains("屯屯屯") {
        return Some((
            STATUS_NOT_MOJIBAKE,
            REASON_MSVC_FILL,
            None,
            vec![
                "classified_not_mojibake_no_repair_attempted",
                "no_invented_characters",
            ],
        ));
    }

    if let Some(offset) = chars.iter().position(|&c| c == '?') {
        let loss = JsonValue::obj(vec![
            ("step", JsonValue::str("encode")),
            ("offset", JsonValue::Int(offset as i64)),
            ("replaced_with", JsonValue::str("?")),
            ("cause", JsonValue::str("errors=replace")),
        ]);
        return Some((
            STATUS_LOST,
            REASON_ENCODE_TRUNCATED,
            Some(loss),
            vec!["original_character_unrecoverable", "no_invented_characters"],
        ));
    }

    None
}

fn recover_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let text = require_text(subject)?;
    let pick = positive_int(subject, "pick", None)?;
    let pick = match pick {
        Some(p) => p,
        None => {
            return Err(OrganError::value_error(
                "mode=recover 需要 subject.pick（不猜最优候选）",
            ))
        }
    };

    let mut records: Vec<Record> = Vec::new();
    if let Some((status, reason, loss, notes)) = triage(text) {
        let rule_id = if status == STATUS_NOT_MOJIBAKE {
            RULE_RECOVER_NOT_MOJIBAKE
        } else {
            RULE_RECOVER_LOST
        };
        let message = if status == STATUS_LOST {
            format!("判死：不可逆（reason={}），不输出未经验证的修复", reason)
        } else {
            format!("分类为不是乱码（reason={}），不尝试修复", reason)
        };
        let evidence = ev(vec![
            ("status", JsonValue::str(status)),
            ("reason", JsonValue::str(reason)),
            ("recovered", JsonValue::Null),
            ("verify", JsonValue::Bool(false)),
            ("loss", loss.unwrap_or(JsonValue::Null)),
            (
                "notes",
                JsonValue::arr(notes.iter().map(|n| JsonValue::str(*n)).collect()),
            ),
        ]);
        add(&mut records, basis, rule_id, message, "verdict", evidence)?;
        return Ok(records);
    }

    let search = chain::search(text, &codec::DEFAULT_ENCODERS, &codec::DEFAULT_DECODERS);
    if search.ranked.is_empty() {
        add(
            &mut records,
            basis,
            RULE_RECOVER_NO_CANDIDATE,
            format!("没有候选可还原（reason={}）", REASON_NO_CANDIDATE),
            "candidates",
            ev(vec![
                ("status", JsonValue::str(STATUS_LOST)),
                ("reason", JsonValue::str(REASON_NO_CANDIDATE)),
                ("recovered", JsonValue::Null),
                ("verify", JsonValue::Bool(false)),
                ("total_candidates", JsonValue::Int(0)),
                ("total_chains", JsonValue::Int(search.total_chains as i64)),
                (
                    "notes",
                    JsonValue::arr(vec![JsonValue::str("depth_limit_reached")]),
                ),
            ]),
        )?;
        return Ok(records);
    }

    let n = search.ranked.len();
    if pick as usize > n {
        return Err(OrganError::value_error(format!(
            "subject.pick={} 越界（候选数 {}）",
            pick, n
        )));
    }

    let entry = &search.ranked[pick as usize - 1];
    let replayed = chain::replay_chain(text, entry.depth, &entry.path);
    let result = search.result(entry);
    if !replayed.verify || replayed.output.as_deref() != Some(result) {
        let failed = match replayed.failed_step {
            Some(f) => f.to_string(),
            None => "None".to_string(),
        };
        let evidence = ev(vec![
            ("status", JsonValue::str(STATUS_LOST)),
            ("reason", JsonValue::str(REASON_VERIFY_FAILED)),
            ("pick", JsonValue::Int(pick)),
            ("recovered", JsonValue::Null),
            ("verify", JsonValue::Bool(false)),
            (
                "failed_step",
                match replayed.failed_step {
                    Some(f) => JsonValue::Int(f as i64),
                    None => JsonValue::Null,
                },
            ),
            ("steps", steps_json(&replayed)),
        ]);
        add(
            &mut records,
            basis,
            RULE_EXPLAIN_VERIFY_FAILED,
            format!("还原复算失败（第 {} 步）：未经验证的修复被抑制", failed),
            &format!("proofs[{}].step[{}]", pick, failed),
            evidence,
        )?;
        return Ok(records);
    }

    let output = replayed.output.clone().unwrap_or_default();
    let path_string = entry.path_string();
    let message = format!(
        "确定性还原：{} 经 {} 可达（已逐步复算）",
        py_repr_str(&output),
        path_string
    );
    let evidence = ev(vec![
        ("status", JsonValue::str(STATUS_RECOVERED)),
        ("pick", JsonValue::Int(pick)),
        ("recovered", JsonValue::str(output)),
        ("path_string", JsonValue::str(path_string)),
        ("depth", JsonValue::Int(entry.depth as i64)),
        ("verify", JsonValue::Bool(true)),
        ("steps", steps_json(&replayed)),
    ]);
    add(
        &mut records,
        basis,
        RULE_RECOVER_RECOVERED,
        message,
        "verdict",
        evidence,
    )?;
    Ok(records)
}

// ------------------------------------------------------------------ file

fn zip_entry_evidence(e: &probe::ZipEntry) -> Vec<(String, JsonValue)> {
    let mut out: Vec<(String, JsonValue)> = Vec::with_capacity(7);
    out.push((
        "raw_name_hex".to_string(),
        JsonValue::str(e.raw_name_hex.clone()),
    ));
    out.push(("flag_bits".to_string(), JsonValue::Int(e.flag_bits as i64)));
    out.push(("flag_utf8".to_string(), JsonValue::Bool(e.flag_utf8)));
    out.push((
        "interpretation".to_string(),
        JsonValue::str(e.interpretation),
    ));
    out.push((
        "name".to_string(),
        match &e.name {
            Some(n) => JsonValue::str(n.clone()),
            None => JsonValue::Null,
        },
    ));
    out.push((
        "alternatives".to_string(),
        JsonValue::arr(
            e.alternatives
                .iter()
                .map(|(c, n)| {
                    JsonValue::obj(vec![
                        ("codec", JsonValue::str(*c)),
                        ("name", JsonValue::str(n.clone())),
                    ])
                })
                .collect(),
        ),
    ));
    if let Some(note) = e.note {
        out.push(("note".to_string(), JsonValue::str(note)));
    }
    out
}

fn file_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let raw = subject.get("bytes_hex");
    let raw_str = match raw.and_then(|v| v.as_str()) {
        Some(s) => s,
        None => {
            return Err(OrganError::value_error(
                "mode=file 需要 subject.bytes_hex（十六进制串）",
            ))
        }
    };
    let data = chain::parse_hex(raw_str)?;
    let preset = probe::parse_preset(subject.get("preset"))?;
    let sections = probe::inspect_bytes(&data, preset);
    let mut records: Vec<Record> = Vec::new();

    let bom = &sections.bom;
    let bom_message = if bom.present {
        format!("BOM 检查：命中 {}（偏移 0）", bom.kind)
    } else {
        "BOM 检查：无".to_string()
    };
    let bom_evidence = if bom.present {
        ev(vec![
            ("present", JsonValue::Bool(true)),
            ("kind", JsonValue::str(bom.kind)),
            ("bytes_hex", JsonValue::str(bom.bytes_hex.clone())),
            ("offset", JsonValue::Int(0)),
            ("byte_length", JsonValue::Int(bom.byte_length as i64)),
        ])
    } else {
        ev(vec![("present", JsonValue::Bool(false))])
    };
    add(
        &mut records,
        basis,
        RULE_FILE_BOM,
        bom_message,
        "bom",
        bom_evidence,
    )?;

    if sections.bom_conflict {
        let (body_hex, as_utf8, as_gb18030) = match &sections.content {
            Some(c) => (c.body_hex.clone(), c.as_utf8.clone(), c.as_gb18030.clone()),
            None => (String::new(), JsonValue::Null, JsonValue::Null),
        };
        add(
            &mut records,
            basis,
            RULE_FILE_BOM_CONFLICT,
            format!(
                "声明了 {} 的 BOM，但正文按该编码不可解码（两解并存，只列证据）",
                bom.kind
            ),
            "bom.conflict",
            ev(vec![
                ("kind", JsonValue::str(bom.kind)),
                ("body_hex", JsonValue::str(body_hex)),
                ("as_utf8", as_utf8),
                ("as_gb18030", as_gb18030),
            ]),
        )?;
    }

    if let Some(u) = &sections.utf16 {
        add(
            &mut records,
            basis,
            RULE_FILE_UTF16_MISALIGNMENT,
            format!(
                "UTF-16 字节数为奇数（{}），错位一字节才能解出；不自动纠正",
                u.byte_length
            ),
            "utf16",
            ev(vec![
                ("byte_length", JsonValue::Int(u.byte_length as i64)),
                ("odd_length", JsonValue::Bool(true)),
                (
                    "unshifted",
                    JsonValue::obj(vec![
                        ("decodable", JsonValue::Bool(false)),
                        ("byte_offset", JsonValue::Int(u.unshifted_offset as i64)),
                    ]),
                ),
                ("shift_offset", JsonValue::Int(1)),
                ("shifted_text", JsonValue::str(u.shifted_text.clone())),
                ("reason", JsonValue::str("odd_byte_count")),
            ]),
        )?;
    }

    if let Some(entries) = &sections.zip_names {
        for (index, entry) in entries.iter().enumerate() {
            add(
                &mut records,
                basis,
                RULE_FILE_ZIP_NAME,
                format!(
                    "ZIP 中央目录名（flag_bits={}，按 {} 解释）：{}",
                    entry.flag_bits,
                    entry.interpretation,
                    py_repr_opt(entry.name.as_deref())
                ),
                &format!("zip.names[{}]", index),
                zip_entry_evidence(entry),
            )?;
            if !entry.alternatives.is_empty() && !entry.flag_utf8 {
                let alternatives = JsonValue::arr(
                    entry
                        .alternatives
                        .iter()
                        .map(|(c, n)| {
                            JsonValue::obj(vec![
                                ("codec", JsonValue::str(*c)),
                                ("name", JsonValue::str(n.clone())),
                            ])
                        })
                        .collect(),
                );
                add(
                    &mut records,
                    basis,
                    RULE_FILE_ZIP_NAME_AMBIGUOUS,
                    "归档名未置 UTF-8 标志，CP437 与 UTF-8 两解并存（工具不选择）".to_string(),
                    &format!("zip.names[{}].alternative", index),
                    ev(vec![
                        ("raw_name_hex", JsonValue::str(entry.raw_name_hex.clone())),
                        ("interpretation", JsonValue::str(entry.interpretation)),
                        ("alternatives", alternatives),
                    ]),
                )?;
            }
        }
    }

    if let Some(csv) = &sections.csv {
        let counts = JsonValue::obj(
            probe::CSV_DELIMITERS
                .iter()
                .enumerate()
                .map(|(k, d)| (*d, JsonValue::Int(csv.counts[k] as i64)))
                .collect(),
        );
        let candidates = JsonValue::arr(
            csv.candidates
                .iter()
                .map(|(c, ok)| {
                    JsonValue::obj(vec![
                        ("codec", JsonValue::str(c.name())),
                        ("decodable", JsonValue::Bool(*ok)),
                    ])
                })
                .collect(),
        );
        add(
            &mut records,
            basis,
            RULE_FILE_CSV_CANDIDATE,
            format!(
                "CSV 候选编码 cp1252/gbk/shift_jis；首行分隔符嗅探 = {}",
                py_repr_opt(csv.delimiter)
            ),
            "csv",
            ev(vec![
                (
                    "delimiter",
                    match csv.delimiter {
                        Some(d) => JsonValue::str(d),
                        None => JsonValue::Null,
                    },
                ),
                ("delimiter_counts", counts),
                ("candidates", candidates),
            ]),
        )?;
    }
    Ok(records)
}

// ------------------------------------------------------------------ scan

struct LineHit {
    input_readability: f64,
    candidates: Vec<(String, String, u8, f64)>,
    total_chains: u32,
}

fn line_hit(line: &str) -> Option<LineHit> {
    if line.trim_matches(chain::py_is_space).is_empty() {
        return None;
    }
    let line_read = chain::readability(line);
    if line_read >= INPUT_READABILITY_BELOW {
        return None;
    }
    let search = chain::search(line, &codec::DEFAULT_ENCODERS, &codec::DEFAULT_DECODERS);
    let mut qualifying: Vec<(String, String, u8, f64)> = Vec::new();
    for entry in &search.ranked {
        let result_read = entry.readability;
        if result_read >= CANDIDATE_READABILITY_AT_LEAST
            && (result_read - line_read) >= READABILITY_GAIN_AT_LEAST
        {
            qualifying.push((
                search.result(entry).to_string(),
                entry.path_string(),
                entry.depth,
                result_read,
            ));
        }
    }
    if qualifying.is_empty() {
        return None;
    }
    Some(LineHit {
        input_readability: line_read,
        candidates: qualifying,
        total_chains: search.total_chains,
    })
}

fn line_hit_evidence(evd: &LineHit) -> Vec<(String, JsonValue)> {
    let candidates = JsonValue::arr(
        evd.candidates
            .iter()
            .map(|(result, path_string, depth, readability)| {
                JsonValue::obj(vec![
                    ("result", JsonValue::str(result.clone())),
                    ("path_string", JsonValue::str(path_string.clone())),
                    ("depth", JsonValue::Int(*depth as i64)),
                    ("readability", JsonValue::Float(*readability)),
                ])
            })
            .collect(),
    );
    ev(vec![
        ("input_readability", JsonValue::Float(evd.input_readability)),
        ("candidates", candidates),
        ("total_chains", JsonValue::Int(evd.total_chains as i64)),
    ])
}

fn py_len(v: &JsonValue) -> usize {
    match v {
        JsonValue::Array(items) => items.len(),
        JsonValue::Object(pairs) => pairs.len(),
        JsonValue::Str(s) => s.chars().count(),
        _ => 0,
    }
}

fn scan_mode(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let files = match subject.get("files") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => {
            return Err(OrganError::value_error(
                "mode=scan 需要 subject.files（[{path, text}]）",
            ))
        }
    };
    let baseline = match subject.get("baseline") {
        Some(b) if b.as_object().is_some() => {
            match b.get("files") {
                None | Some(JsonValue::Array(_)) => {}
                Some(_) => {
                    return Err(OrganError::value_error(
                        "mode=scan 需要 subject.baseline（对象且含 \"files\" 数组）",
                    ))
                }
            }
            b
        }
        _ => {
            return Err(OrganError::value_error(
                "mode=scan 需要 subject.baseline（对象且含 \"files\" 数组）",
            ))
        }
    };
    let existing_items =
        match subject.get("existing_paths") {
            Some(JsonValue::Array(items)) if items.iter().all(|v| v.as_str().is_some()) => items,
            _ => return Err(OrganError::value_error(
                "mode=scan 需要 subject.existing_paths（基线路径的存在性由输入层提供，器官不读盘）",
            )),
        };

    let mut allowed: HashMap<String, JsonValue> = HashMap::new();
    let mut baselined_paths: BTreeSet<String> = BTreeSet::new();
    let baseline_files: &[JsonValue] = match baseline.get("files") {
        Some(JsonValue::Array(items)) => items.as_slice(),
        _ => &[],
    };
    for entry in baseline_files {
        if entry.as_object().is_none() {
            return Err(OrganError::value_error("baseline.files 的每一项必须是对象"));
        }
        let rel = match entry.get("path").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => continue,
        };
        let allowed_hits = match entry.get("allowed_hits") {
            Some(v) if v.truthy() => v.clone(),
            _ => JsonValue::Array(Vec::new()),
        };
        allowed.insert(rel.clone(), allowed_hits);
        baselined_paths.insert(rel);
    }

    let mut hits: Vec<(String, usize, LineHit)> = Vec::new();
    for item in &files {
        if item.as_object().is_none() {
            return Err(OrganError::value_error("files 的每一项必须是 {path, text}"));
        }
        let rel = match item.get("path").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => {
                return Err(OrganError::value_error(
                    "files 的每一项必须是 {path: str, text: str}",
                ))
            }
        };
        let text = match item.get("text").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => {
                return Err(OrganError::value_error(
                    "files 的每一项必须是 {path: str, text: str}",
                ))
            }
        };
        for (index, line) in chain::py_splitlines(text).into_iter().enumerate() {
            if let Some(evd) = line_hit(line) {
                hits.push((rel.to_string(), index + 1, evd));
            }
        }
    }

    let existing_set: HashSet<&str> = existing_items.iter().filter_map(|v| v.as_str()).collect();
    let mut records: Vec<Record> = Vec::new();
    for (rel, number, evd) in &hits {
        let evidence = line_hit_evidence(evd);
        if let Some(v) = allowed.get(rel) {
            add(
                &mut records,
                basis,
                RULE_SCAN_BASELINED,
                format!("已登记命中（基线允许 {} 条记录），不阻断", py_len(v)),
                &format!("{}:{}", rel, number),
                evidence,
            )?;
        } else {
            add(
                &mut records,
                basis,
                RULE_SCAN_NEW,
                "新增命中：这一行在冻结集合内存在可读性更高的无损候选".to_string(),
                &format!("{}:{}", rel, number),
                evidence,
            )?;
        }
    }

    let stale: Vec<String> = baselined_paths
        .iter()
        .filter(|p| !existing_set.contains(p.as_str()))
        .cloned()
        .collect();
    for path in &stale {
        add(
            &mut records,
            basis,
            RULE_SCAN_STALE,
            "基线登记的文件已不在磁盘上（不影响阻断）".to_string(),
            &format!("baseline.stale[{}]", path),
            ev(vec![("path", JsonValue::str(path.clone()))]),
        )?;
    }

    if hits.is_empty() && stale.is_empty() {
        add(
            &mut records,
            basis,
            RULE_SCAN_CLEAN,
            format!("干净语料：{} 个文件全部零命中", files.len()),
            "scan",
            ev(vec![
                ("files_scanned", JsonValue::Int(files.len() as i64)),
                ("new", JsonValue::Int(0)),
                ("baselined", JsonValue::Int(0)),
                ("stale", JsonValue::Int(0)),
            ]),
        )?;
    }
    Ok(records)
}

// ------------------------------------------------------------------ entry

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_value = subject.get("mode");
    let mode = match mode_value.and_then(|v| v.as_str()) {
        Some(m) if MODES.contains(&m) => m,
        _ => {
            let repr = match mode_value {
                Some(v) => py_repr_value(v),
                None => "None".to_string(),
            };
            return Err(OrganError::value_error(format!(
                "subject.mode 非法：{}（允许 {}）",
                repr,
                MODES.join(" / ")
            )));
        }
    };
    match mode {
        "attr" => attr_mode(subject, basis),
        "explain" => explain_mode(subject, basis),
        "recover" => recover_mode(subject, basis),
        "file" => file_mode(subject, basis),
        _ => scan_mode(subject, basis),
    }
}
